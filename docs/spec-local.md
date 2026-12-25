# Isonomic Inference: spec, the machine, memory and reranking

Part of [spec.md](spec.md): what the probe, the estimate, reranking and the
catalogue's descriptive fields must do. What is built is in
[status.md](status.md).

## probe

`isonomic-probe`: what this machine has for running models.

- Two halves. `ProbeRecord`, read once: operating system, architecture,
  processor (name, threads, physical cores, performance cores where the
  processor has more than one kind), total memory, and accelerators best
  first, each with its interface (Metal, CUDA, Vulkan) and its memory
  (unified with an optional working-set limit, or its own with an optional
  size), the kind of computer (laptop, desktop, server) and the maker's
  name for the model, which is for a name or a picture only. `Sample`, read
  on demand: memory available, one-minute load, power source, thermal state
  (nominal, fair, serious, critical), free memory of each accelerator in the
  record's order.
- Every field the platform does not report is `None` or empty, never a
  guess. `ProbeRecord::machine_noun` gives "Mac" on macOS and "computer"
  elsewhere, for sentences about the machine.
- `ProbeSource` is the seam: `SystemSource` reads the machine, and
  `FixedSource` answers with fixed values for tests and tools.
- Linux: `/proc/cpuinfo`, `/proc/meminfo`, `/proc/loadavg`, GPU devices
  under `/sys/class/drm` by PCI vendor (NVIDIA as CUDA, AMD as Vulkan with
  its own memory, Intel as Vulkan sharing system memory), power supplies
  under `/sys/class/power_supply` (not those of a mouse or a headset),
  thermal zones under `/sys/class/thermal`, the firmware's chassis type and
  product name, or the device tree's model, and the NVIDIA tool where it is
  installed at a fixed path (never looked up on `PATH`). The thermal state
  is the worst zone's, by the trip points the system itself acts on: past an
  active one fair, the highest passive one serious, a hot or critical one
  critical; zones whose trip points only notify programs are left out.
  Free memory is known for NVIDIA and AMD GPUs; when the NVIDIA tool is
  installed and does not answer, no free figure is given. macOS: `sysctl`,
  `vm_stat`, `pmset` and `notifyutil` (the system's thermal pressure
  level); a Mac with an internal battery is a laptop. Apple silicon lists its GPU as Metal with unified
  memory; an Intel Mac lists none, because the server's builds for it
  leave the GPU out.
- Commands run by absolute path, with an empty environment, and get
  `COMMAND_LIMIT` (3 s) to answer; one that does not is killed and says
  nothing. That limit is a safety limit on waiting for the system.
- The probe is not asked on a request's path; the caller keeps the record
  and samples when it needs to.

## estimate

`isonomic-estimate`: the memory a load needs, from the model file's header.

- `GgufHeader` reads a GGUF file's metadata and tensor table and nothing
  after it. Every count and length is bounded before anything is allocated
  for it; the tokeniser's vocabulary is read past, keeping its length.
- `ModelShape`, from the headers of every file of a model: the weight bytes
  of each repeating layer, the token table, the output layer (for tied
  embeddings, the copy the server makes of the token table), and what each
  layer keeps: a cache per token (full attention, or a sliding window where
  the file says which layers use one), a state per slot (recurrent layers),
  or nothing (encoders, which embedding and reranking models are).
- `estimate(shape, LoadShape { context, slots, micro_batch, offload })`: weights, cache
  (16-bit elements over the launch's context; a window at most its width
  per slot plus one batch), and scratch for one batch, with the part held
  by the accelerator when layers are offloaded. The token table stays in
  system memory. Where the file names a window but not its layers, every
  layer is priced as full attention: an upper bound.
- `Budget::from_probe`: what a load may use. A separate GPU: its free
  memory, else its size, less 5 %. Unified memory: the GPU's working-set
  limit where the system reports one, else two thirds of memory up to
  36 GiB and three quarters above (an assumption until the system's own
  figure is read), and never more than memory less a 1 GiB reserve. System
  memory: available, else total, less the reserve. No GPU is offloaded to
  where the server cannot use it well (a GPU sharing memory on Linux).
- `plan(shape, context, slots, budget)`: every layer on the accelerator if
  it all fits, otherwise the most layers that fit, the rest on the
  processor; and whether the load fits at all (`None` where the budget is
  unknown). With unified memory the whole load must fit system memory.

## Tuning from the probe

`LaunchTuning::from_probe`: every layer on the accelerator where the server
can use one (Metal; CUDA; a Vulkan GPU with its own memory), none where
there is none; generation on the performance cores where the processor has
two kinds. `LaunchTuning::from_plan` takes the layer count from a plan. The
engine chooses whether to use them; unset tuning still sends nothing.

- Conversations a chat launch sets aside to come back to may take a
  sixteenth of the machine's memory, at most 8,192 MiB, which is what the
  server allows itself on any machine. The estimate does not count them.
- An embedding or reranking launch reads each input in one step, so it is
  always sent both batch sizes: the context one slot has, unless set. An
  input up to the context is then accepted. `LlamaConfig::micro_batch` is
  the figure, and `plan_with_batch` prices a load with it.
- Memory locking stays unset: locked memory cannot be given back when the
  person opens something else, and most systems limit it far below a
  model's size.

## Reranking

- `Capability::Rerank` and `ServerMode::Rerank`: an instance started with
  `--reranking` scores passages against a query and does nothing else. The
  switch is reserved: only the mode turns it on.
- `LocalLlama::rerank(query, documents)`: one score per document, in
  document order, higher is a better answer; documents go out in batches of
  the provider's batch count. A reply that is not one finite score per
  document is a protocol error; a document the server refuses for its size
  is named by its index. No documents need no server. The frozen provider
  trait is unchanged: reranking is a method of the local provider.

## Catalogue fields

- `family`: the model an entry is one quantisation of, for grouping.
  `format`: `gguf`, the only one. `quantisation`: as the file name spells
  it. Every built-in entry has all three.
- `weights_hash()`: the hash that names the weights (the file's SHA-256, or
  for a split model the SHA-256 of its files' hashes in order).
- `embed_prefixes` (`query`, `document`): text an embedding model expects
  before each kind of input, as its model card gives it. Only embedding
  models may have them. `default_rerank` names the default reranking model.
- `LocalLlama::embed_as(kind, inputs)` puts the prefix for the kind before
  each input and returns the vectors with their identity: the model, its
  weights hash where the provider was given one, and the vectors' length.
  Plain `embeddings` calls are sent as they are.
