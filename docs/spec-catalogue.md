# Isonomic Inference: spec, the catalogue

Part of [spec.md](spec.md): who made each model, what it is, where to read
about it and what one may do with it. What is built is in
[status.md](status.md).

## The things and how they link

```
Maker ──makes──► Family ──has──► Model ──comes as──► Package
                                  │  ├─ under ► Licence
                                  │  └─ runs on ► Engine
                                  └─ links: model card, website, GitHub, paper, announcement
```

| Thing | What it is | Where it lives |
| --- | --- | --- |
| Maker | Who trained it; may have a parent (Qwen, parent Alibaba) | `crates/library/catalogue/makers.json` |
| Family | A name shared by sizes and releases (Qwen3.5) | `catalogue/families.json` |
| Model | One trained model; every fact about it, once | `catalogue/models/{text,search,speech}.json` |
| Package | One way to install it: a quantisation and its files | the manifest's entries (`crates/library/models.json`, `models/*.json`) |
| Licence | What anyone may do with it | `catalogue/licences.json` |
| Engine | The program that runs a package | `catalogue/engines.json` |

- A package is a manifest entry. Its `family` field names its model
  record. Package ids are unchanged, so installed models, presets and
  settings keep working.
- `Catalogue::builtin()` (module `model_catalogue`) loads its files and
  the package files, and checks every link. It refuses: an id listed twice; a model, family or
  maker that names an unknown maker, family, licence, engine, parent or
  replaced model; a family and its model from different makers; a licence
  that refuses commercial use; an engine that cannot do one of its model's
  jobs or read its package's format; a model with no package; a package
  with no model.
- A fact has one home. A package file holds only the package's own
  facts: its id, name, `family` (its model record), format, quantisation,
  file name, source address, SHA-256, split files or parts, size, context, memory,
  embedding prefixes, `always_reasons` and draft flag. Its capabilities (the model's jobs), licence (name, URL and
  whether commercial use is allowed), publisher (the maker's name), one
  line (`about`) and tags (the model's abilities) are filled in from its
  model record when the catalogue is loaded, and a package file that
  spells one of them out, under the entry's name or the record's (`jobs`,
  `licence`, `maker`, `abilities`), is refused. `Manifest::builtin()` is the
  catalogue's manifest, so every reader of an entry gets the record's
  values. `vision` is among no tags until reading pictures works.

## A model record

R is required. A value we do not have is left out, never guessed.

| Field | | Notes |
| --- | --- | --- |
| `id`, `name`, `family`, `maker` | R | `id` is the packages' `family` |
| `about` | R | One line of ours, at most 80 characters |
| `jobs` | R | The capabilities, from the table below |
| `engine`, `licence` | R | Ids in their files |
| `links.model_card` | R | The maker's own page for the weights |
| `links.website`, `github`, `paper`, `announcement` | | From the model card. A paper is the maker's own, as the card asks to cite it, never a method the model builds on |
| `released` | | `YYYY-MM-DD`, the day the maker published the weights on Hugging Face |
| `parameters` | | All weights, every expert counted, from Hugging Face |
| `languages` | | ISO 639-1 codes the model card names |
| `abilities` | | `tools`, `reasoning`, `code`, `word-times`; `vision` stays off until reading pictures works |
| `replaces` | | The record this release follows |

From the jobs follow, in code (one table, `facts` in `types.rs`): the
**kind**, what it **accepts** and **makes** (`text`, `image`, `audio`,
`video`, `vectors`, `scores`, `segments`), and Hugging Face's task name.

| Kind | Jobs | Engine |
| --- | --- | --- |
| `text` | `chat` | llama-server |
| `search` | `embeddings`, `rerank` | llama-server |
| `speech` | `transcription`, `speech_detection` | transcribe.cpp |
| `image` | `text_to_image`, `image_edit` | sd-server |
| `video` | `text_to_video`, `image_to_video` | sd-server |
| `voice` | `text_to_speech` | audio.cpp |
| `music` | `text_to_music`, `sound_effects` | audio.cpp |

A kind exists only once an engine is chosen for it, so kinds that nothing
can run (vision tools, 3D, biology) never reach an app. An engine is
`ready` once this repository runs it. `Catalogue::offered()` gives the
packages apps are offered: those of ready engines, drafts too, each with
`proven`. It is the one rule behind `kinds()` (the kinds an app shows, in
the order it lists them, and no others), `records()` and
`runnable_manifest()`. Until sd-server and audio.cpp are ready, their
models are in the catalogue for planning only: `Manifest::builtin()` holds
only the packages of ready engines (`Catalogue::runnable_manifest`), so no
list that offers a download shows them.

A maker has at least one of `website`, `github`, `hugging_face`, and a
`mark`: one or two letters, set by hand so no two makers share them (in
any case), drawn on its monogram by the UI Kit's `MakerMark`. A `logo` is
optional: its `file` in `crates/library/catalogue/logos/` (read with
`logo_bytes`; `Logo::media_type` from its ending), a `permission` of
`granted`, `open-terms`, `not-asked` or `refused`, `granted_by` (who gave
leave and when, set exactly when `granted`), the `source` of the
drawing, a `tile` (`auto`, the kit's neutral square, where a black logo
turns light in dark mode; `light`; `dark`; or `full`, where the file fills
the square) and the maker's brand `terms` page where there is one. A
public build shows a logo only for the first two permissions, and
otherwise the monogram. `Maker::mark()` makes that choice, so every app
follows the same rule: `Mark::Logo` or `Mark::Monogram`. The built-in
catalogue requires a mark for every maker; only a `CatalogueRecord` sent by
an engine from before marks reads with an empty `mark`, and then shows the
name's first letter. Every logo we
carry is `granted`; Silero and Thinking Machines Lab have none yet and
show their monograms.

A package of several different files lists them in `parts`, each with a
`role` (`weights` first, then `text-encoder`, `decoder`, `voices`), its file,
address, SHA-256 and size, and a `format` (`gguf` or `safetensors`). Its
own file is the weights part and its size is all the parts together. Its
engine must read every part's format. A file two packages share is kept
once. A file name ends as its format does, and a package that is not GGUF
is always listed as parts, so each file reaches its engine with its own
ending. A manifest is refused when two entries are the same weights, or
when one file name (in any case) stands for two different files: a
directory of files under their published names could hold only one of
them. Two packages that share a file may give it different names.

A licence has `name` (SPDX), `url`, `commercial` (`yes`, `limits`, `no`),
and optionally `conditions`, `limit` and `excluded_regions`. `limit` is one
plain sentence of what the licence forbids or asks ("Not for commercial
use"). It is set exactly when the licence is not free for any use
anywhere (`commercial` is not `yes`, or `excluded_regions` is not empty),
so no limit goes unsaid (`Licence::listing_problem`), and a licence that
grants no rights in the US is refused. The limit and the excluded regions
reach each package's `license`, with `commercial_use` false only for `no`;
apps and `cargo xtask models` and `fetch` show the limit before the
download starts. The library does not ask for it itself: the app that
starts a download (the Models page, setup and the offer in Chat) shows
`license.limit` first. A manifest entry that is not free must state a
limit too, wherever the manifest came from. No default model may have a limit (`ManifestError::DefaultHasLimit`):
the person always chooses one of these.

The catalogue is compiled in: new models arrive with an app update. A signed
list that refreshes by itself comes later.

## The record an engine sends

`Catalogue::records()` is what an engine sends to apps: one record for each
offered package, so each is of a kind `kinds()` shows. Marking an engine
ready adds records of its kinds, so apps (the SDK's record) must know those
kinds before an engine that serves them is marked ready. The `cargo xtask`
tools (`models`, `fetch`, `check`) work on every package, those of engines
that are not ready too.
`Package::record()` gives a `CatalogueRecord`, flat, for apps: `id` (the
package), `model`, `name`, `kind`, `jobs`, `accepts`, `makes`, `about`,
`maker` (the whole maker), `family` (`id`, `name`), `links`, `licence` (the
whole licence), `released`, `parameters`, `languages`, `abilities`,
`engine`, `quantisation`, `download_bytes` (all its files), `min_ram_gb`,
`proven` (our engine has loaded it and had an answer: the entry is not a
draft) and `published_by` (the Hugging Face account that put the files up,
when it is not the model card's, such as `unsloth`).

## What is in it

69 models from 30 makers: 27 for chat, 6 for embeddings and 1 for reranking
(the 34 local models of before), two for speech: Cohere Transcribe 2.0
Nano (two packages) and Silero VAD v6.2; and the first default for each new
kind, all drafts until their engine has run them: Z-Image Turbo and FLUX.2
klein 4B (pictures; both read the prompt with the same Qwen3 4B file, kept
once), Wan 2.2 5B (video), Kokoro 82M (voice) and ACE-Step 1.5 Turbo
(music).

From the wider list of popular open models, 15 more for chat, 3 for
embeddings and 1 for reranking, each with one GGUF package and a draft
until it has been run (eight of them have; see status.md, 28 December)
(`catalogue/models/text-more.json` and `search-more.json`; packages in
`models/more-text.json`, `more-text-large.json` for those that need 128 GB
or more, `more-text-huge.json` for 256 GB or more, and `more-search.json`).
Models with no package from a trusted account, or whose smallest usual
package is over 400 GB, are left out until one exists, and so is a package
whose file does not say how to pool for search (its header lacks the
pooling type, or the reranking head).

Nine more for chat have licence limits, shown before the download: Qwen3.8
Flash Next, MiniMax M3.1 Flash, Mistral NemoChonk Nano 95B, Hy4.1 Flash,
LFM3 1.7B, LFM2.5 24B and Llama 3.1 8B, 3.2 3B and 3.3 70B.
