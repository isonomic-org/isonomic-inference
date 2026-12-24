# Contributing to Isonomic Inference

Read [docs/spec.md](docs/spec.md) for what the repository does. Its
boundaries are in the [README](README.md#boundaries).

## Code

- Every source and doc file stays under 20 KB. Split by responsibility.
  `Cargo.lock` is exempt.
- Hermetic tests are the default: stand-in binaries, the fake model server
  and an injected clock (`ManualClock`). No test may depend on the machine's
  free memory, real timers, a GPU or the network. Tests move time with
  `advance`; real time appears only as a safety limit on waiting for the
  operating system.
- Every policy wait in production code goes through a `Clock`. Do not call
  `tokio::time` directly outside `SystemClock`.
- A worker is started with an environment built from an allow-list, on
  loopback only, with a port and a secret chosen at launch, in its own
  process group, with a guardian. Do not add a path around any of these.
- The provider trait in `crates/provider/src/provider.rs` is frozen, and so
  are the types it speaks in `crates/inference-core/src/chat.rs`. Changing
  either needs a maintainer's approval.
- Environment variables use the `ISONOMIC_` prefix. `LLAMA_API_KEY` is the
  model server's own variable.

## Pull requests

- One topic for each branch and pull request. Docs change in the same pull
  request as the behavior they describe.
- Run these before pushing. CI runs the same, and the allow-list check on
  the protocol crate's dependencies:

```sh
cargo fmt --all
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

- Never commit secrets, keys or tokens. Report a security problem as `SECURITY.md` describes.

## Licence

- This repository is licensed GPL-3.0-or-later. Keep `LICENSE` unmodified, keep `license = "GPL-3.0-or-later"` in every `Cargo.toml`, and start every new source file with `Copyright 2026 Anud Inc.` and `SPDX-License-Identifier: GPL-3.0-or-later`. Keep existing copyright and licence notices.
