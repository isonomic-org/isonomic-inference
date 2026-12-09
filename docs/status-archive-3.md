# Isonomic Inference: status, entries from 9 December 2026

Entries moved out of [status.md](status.md) to keep it small, newest first.
Older ones are in [status-archive-2.md](status-archive-2.md) and
[status-archive.md](status-archive.md).

## 2026-12-09 · The start-interval test waits for the right sleep

Fixes #101.

- `ManualClock::sleeping_for(duration)` counts the waiting sleeps that end
  exactly that long from now, so a test can tell a retry interval from a
  probe timeout that is running at the same time.
- `a_worker_is_probed_at_the_start_interval_until_its_probe_passes` waits
  for the 5 s wait between start probes before it moves the clock; before,
  it could move the clock while only the probe's timeout was waiting, and
  then hang. 200 runs in a row passed with all cores busy.

## 2026-12-09 · Catalogue addresses pinned to a commit

Fixes #57.

- Every `source_url` in `crates/library/models.json` and `models/*.json`
  names a commit of the model's repository in place of `main`. Each commit
  is one at which the host serves the file with exactly the entry's
  `size_bytes` and `sha256`; for 35 entries that is the newest commit.
- `qwen3.8-27b-q4-k-m`: its file on `main` changed (now 19403678976
  bytes). The entry is pinned to `a316ea5`, the newest commit that still
  serves the recorded file (18973870528 bytes, `c600de03…`), so it installs
  again unchanged. The newer file is not adopted until it has been run.
- `ModelEntry::source_revision()` returns the pinned commit, or `None` for
  a branch, a tag or a malformed address. `crates/library/tests/catalogue.rs`
  fails on any entry without one, and on an address that does not end in
  the entry's file name.
- `cargo xtask check-catalogue [<id>...]` sends one HEAD request per entry
  (redirects not followed, 30 s limit each) and compares the host's
  `x-linked-size` and `x-linked-etag` with the entry, and `x-repo-commit`
  with the pin; a missing header is a failure. It needs the network and is
  run by hand, not in CI; its comparison is unit-tested offline. On
  9 December all 36 entries matched.
- Not done here: the engine could compare a download's `content-length`
  with `size_bytes` before writing anything.

## 2026-12-09 · Tool calls without an index; a refused chunk changes nothing

Fixes #70.

- The local provider keeps a `ToolIndexer` per stream
  (`crates/provider/src/sse.rs`). A fragment with an index goes there; one
  without an index but with an id goes where that id went before, or else
  to the next index not yet used. A server that sends each call in its own
  event without an index now gets one call per id instead of a refused
  stream. A fragment with neither is still refused.
- `ToolCallAssembler::push` applies a chunk whole or not at all: a refused
  chunk leaves the assembler as it was.
- `ToolCallAssembler::finish` never gives a call an id (`call_<index>`)
  that the model gave another call; it adds a suffix instead.
