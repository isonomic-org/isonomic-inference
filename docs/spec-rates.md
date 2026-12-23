# Isonomic Inference: spec, how fast a model runs

Part of [spec.md](spec.md): what the rates crate and the calibration run
must do. What is built is in [status.md](status.md).

A person choosing a model, and the engine choosing a device, need tokens per
second, not a memory sentence. The figure is measured or it is absent; it is
never worked out from the model's size.

## crates/rates

- A rate belongs to a `Load`: a model (`WeightsId`) and what it runs on
  (`RunsOn`: the processor, an accelerator, or both).
- `table_rate(record, load)`: the built-in table (`crates/rates/table.json`),
  figures somebody measured, matched by the name of the processor or the
  accelerator. A figure for one product is not used for a faster one with a
  longer name ("M4" and "M4 Pro"). A figure taken on a busy machine is
  marked `at_least`.
- `RateBook`: what this machine measured, in one file the engine names. A
  measurement replaces the table's figure. The file is written whole or not
  at all; one that is missing, damaged or another machine's is an empty
  book, because the figures can be measured again.
- `needs_calibration(load, server_build)`: nothing measured yet, or only
  with another build of the model server. The old figure stays in use until
  the new one is in.
- `calibrated` sets the writing speed. `observe` takes what the server says
  a real reply cost (`WorkerMetrics::last_reply`) and moves the figures a
  quarter of the way, so one slow reply does not spoil them. It leaves out
  replies under 32 tokens and prompts under 256.

## Calibration

`LocalLlama::calibrate`, for the engine to call after a model's first load,
once the reply that loaded it is done:

- It writes for three seconds on the supervisor's clock and returns the
  tokens after the first one and the time they took, both as the server
  reports them. The figure is for writing; reading speed comes from real
  prompts, which are long enough to say something.
- It starts nothing, and does not run while a request is in flight. When
  one comes in, the run ends within a twentieth of a second and gives no
  figure.
- It waits at most 20 seconds for its first token.
- Its text is not kept, and it is not a reply: `last_reply` is unchanged.

## Filling the table

`cargo xtask bench --server <path> --model <gguf> --id <model-id>` runs
three rounds and a calibration on a real server and prints a line for the
table. `--on processor` measures a machine without its accelerator. It is
run by hand, on an idle machine.
