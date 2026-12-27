# Isonomic Inference: spec for the model store

Part of [spec.md](spec.md): how weight files are named, listed and removed.
What is built is in [status.md](status.md). `ensure_model` and its
relatives, which keep a file under its published name, are unchanged; the
store is built on them.

## One id for a model

A model is the list of its files' hashes. `WeightsId` is the file's SHA-256
for a model of one file and, for a split model or a model of parts, the
SHA-256 of its files' hashes in order, one per line (`weights_id`). Two quantisations are two
models. The id is the same on every device: the catalogue
(`ModelEntry::weights_id`, `Manifest::by_weights`), the store's index and
the identity of embedding vectors use it. No two catalogue entries share
one.

## ModelStore

One directory per engine:

- `<sha256>.gguf`: a weight file, whatever its format. The same weights are
  stored once, also when two models share a part.
- `split/<id>/model-0000k-of-0000n.gguf`: for a split model, one link per
  file, named the way the model server finds the parts. They hold no bytes.
- `split/<id>/<role>.<format>`: for a model of parts (`parts` in the
  catalogue: weights, text encoder, decoder, voices), one link per part,
  such as `decoder.safetensors`, so an engine is given each file by role
  with the ending its format needs. The index keeps each part's link name,
  each checked as a plain file name when it is read. An index that lists a
  model of parts is written as version 2, so a build that does not know
  parts refuses it rather than drop the link names when it saves.
- `index.json`: each model's id, name, catalogue id, files, pin and place in
  the order of use. It is changed under a lock across processes and
  replaced whole. The order of use is a counter, not a time. A model with a
  file missing is not listed. An index that cannot be read is a typed error
  and is never overwritten.

`ensure` fetches through the one downloader, with every check it makes, from
any source, and returns the paths to start the model server with. `touch`
marks a model as used, `set_pinned` keeps it, `remove` removes it because
the person asked. `adopt` takes over files that earlier versions kept under
their published names, unfinished downloads included, by renaming them.
Nothing is fetched again, and a file is still hashed before every use.
`weight_store` serves the catalogue's files to the person's other devices
by hash.

## Importing a file the person has

`import` takes a GGUF file the catalogue may not know; for a split model, any
of its files with the others next to it.

- The header says what it is: name, architecture, context length,
  quantisation, license, and whether it chats, embeds or reranks. The
  file's own text is cleaned and bounded, and trusted for nothing. An
  adapter, a projector, a file without weights, one cut short or one part of
  a split model on its own is refused before anything is copied.
- It is hashed and copied into the store through the downloader, with the
  person's file as the source. The original is left as it is.
- It is listed as imported (`StoredModel::imported`) and named in requests by
  its id. When its hash is a catalogue model's, it is listed as that model.
- It is never offered to another device: `weight_store` serves catalogue
  files only.
- The last copy of an import is never removed to make room. The engine names
  the models it knows to be on another device (`StoreUse::elsewhere`).

## Room

Before a fetch, `plan_eviction` ([spec-compute.md](spec-compute.md)) decides
what has to go so that the missing files fit the person's limit and leave
the free space they keep. The least recently used model goes first; never a
pinned one, one the engine names as loaded, or the last copy of an import;
and nothing at all when room cannot be made (`StoreError::NoRoom`).

- A model that loses a file goes whole; a file another model uses stays.
- Nothing is removed until a source has answered for every missing file, so
  a person who is offline loses no model to a fetch that cannot start.
- Bytes of an unfinished download are counted once, and a damaged file gives
  back the space it takes.
- A fetch holds a lock (`<id>.fetch.lock`) from beginning to end and notes
  its files in the index, so every process that shares the store counts them
  as if they were here and leaves them alone. A second fetch of the same
  model waits for the first.
- A file that no model lists and no running fetch wants is what a failed
  fetch left: it counts towards the limit and goes first. The exception is a
  whole file that was there when there was no index: it may be an import
  whose index was lost, so it counts and stays until `adopt` or a fetch
  finds that it is the catalogue's.
- A file somebody works on is not room and is not waited for. The index's
  lock is never held while a download is waited for.
- A model already here needs no room, and starts even where the index cannot
  be written.
- A pinned model that loses a file is not listed, but is pinned again once
  it is whole. `remove` forgets it.
- Nothing goes for a model that is refused anyway: a file named twice or too
  large, or a split model on a drive that cannot hold links.
- Where locks do not reach other processes, nothing is removed to make room,
  because another process could be using it. `remove` still works.
- On a full disk `remove` deletes the files first and then writes the index.
