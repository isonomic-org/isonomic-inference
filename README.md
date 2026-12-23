# Isonomic Inference

Runs AI models on the user's own machine. A Rust library plus worker
processes. No UI.

Isonomic Desktop's engine uses this repo to serve local models, and the first
app, Chat, cannot work without it. The engine depends on this repo. This repo
depends on nothing else in Isonomic.

## Layout

| Directory | Package | What it holds |
| --- | --- | --- |
| `crates/inference-core` | `isonomic-inference-core` | Model references and metadata, capabilities (chat, embeddings, rerank), chat and embedding types, the memory gate trait and its denial type, injectable clocks |
| `crates/library` | `isonomic-model-library` | The manifest of known models, checksum-verified downloads from the published address or another of the person's devices, the holder's side of such a transfer, and the store's limit |
| `crates/worker` | `isonomic-worker` | The lifecycle of a model worker process, for any kind of worker |
| `crates/llama` | `isonomic-llama` | The llama.cpp server as a worker |
| `crates/probe` | `isonomic-probe` | What the machine has for running models: processor, memory, accelerators, and a live sample |
| `crates/estimate` | `isonomic-estimate` | The memory a model load needs, from the model file's header, and how many layers fit the accelerator |
| `crates/protocol` | `isonomic-model-protocol` | One vocabulary for a conversation with a model, and pure translation to and from the messages and chat wire formats (client direction); the server direction and the responses format behind the `server` feature |
| `crates/provider` | `isonomic-provider` | The frozen provider trait and the local provider |
| `crates/speech` | `isonomic-speech` | Speech to text on the person's own computer, as a library and as the worker `isonomic-speech-worker` |
| `crates/speech-client` | `isonomic-speech-client` | The speech worker behind the supervisor, for the engine, and the messages it speaks |
| `crates/testkit` | `isonomic-inference-testkit` | Test support: a fake model server, stand-in binaries, clock helpers |
| `xtask` | `xtask` | Repository tasks, including the smoke test |

Reserved crate name, not built yet: `image`. It will be a worker on top of
`crates/worker`.

What exists today is in [docs/status.md](docs/status.md). What the repo is
meant to do is in [docs/spec.md](docs/spec.md) and
[docs/spec-compute.md](docs/spec-compute.md) and
[docs/spec-store.md](docs/spec-store.md). Where work stands, issue by
issue, and which features remain, is in [docs/PROGRESS.md](docs/PROGRESS.md).

The architecture documentation of this project is maintained outside this
repository.

## Verify

Everything is testable without a Mac, a GPU or the network. Building
`crates/speech` needs CMake and a C++ compiler.

```sh
cargo fmt --all
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

The tests are hermetic: a stand-in binary takes the place of the model
server, a fake server speaks its HTTP surface, and time is a clock the tests
move by hand.

## Smoke test

One test is not hermetic, and it is opt-in. It runs one chat completion and
one embedding against a real llama.cpp server binary and a real model, and
prints a report to paste back:

```sh
cargo xtask smoke --server /path/to/llama-server --model /path/to/model.gguf
```

Add `--embedding-model /path/to/embed.gguf` to use a dedicated embedding
model. Without it, the chat model is reused with mean pooling.

To measure how fast a model runs on this machine, for the table of rates
([docs/spec-rates.md](docs/spec-rates.md)):

```sh
cargo xtask bench --server /path/to/llama-server --model /path/to/model.gguf --id <model-id>
```

To get a model from the manifest, hash-verified:

```sh
cargo xtask models
cargo xtask fetch qwen3.5-4b-q4-k-m --dir models
```

## Catalogue check

Every catalogue address is pinned to a commit of the model's repository, so
the file behind it cannot change. To confirm that each address still serves
the size and SHA-256 its entry records, without downloading anything (one
HEAD request per entry; needs the network, so it is run by hand, not in CI):

```sh
cargo xtask check-catalogue            # every entry
cargo xtask check-catalogue <model-id> # only some
```

It exits with an error and names each entry that does not match. To add or
update an entry, take the commit hash from the model host, put it in the
address in place of a branch name, and run the check on it.

## Boundaries

- This repo must not depend on `isonomic-capsule`, `isonomic-sdk` or any UI
  crate.
- `crates/protocol` is pure: no network, files, processes or clocks, and
  only the dependencies on `crates/protocol/deps-allow.txt`. CI enforces the
  list.
- The path to the model server binary is an input. This repo knows nothing
  about bundles.
- The memory gate trait is defined here because this repo is its consumer.
  The real, hardware-aware gate lives in the engine and is injected. Only a
  fixed-budget gate for tests and tools ships here.
- The router, remote providers, API keys for remote services, the HTTP
  endpoint, placement across devices, the device network, the hardware
  profile on the wire and binary bundling are out of scope. The model
  server stays on loopback; another device reaches it only through the
  engine.

## Working here

See [CONTRIBUTING.md](CONTRIBUTING.md).
