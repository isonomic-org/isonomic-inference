# Isonomic Inference: speech to text

What `crates/speech` is supposed to do. What is built is in
[status.md](status.md).

## Purpose

Turn what a person says into text on their own computer. Sound stays in
memory: this crate never writes it to disk and never uses the network.

## Sound

16 kHz, one channel, `f32` from -1 to 1. `audio::from_i16` converts 16-bit
samples. One call takes 20 ms to 30 minutes, less when the model has its
own limit; a sample that is not a number is refused.

## The runner

```rust
let mut speech = Speech::load(&SpeechModels::new(path))?;
let text = speech.transcribe(&pcm, "en")?;
```

- Loading is slow and happens once. One session is kept for the lifetime of
  `Speech`. Calls block and run one at a time.
- The language is required. The plain code of a tag is used (`en-US` is
  `en`), unless the model lists the whole tag. `knows` and `languages` tell
  a caller when it needs another model.
- Filler words are kept when the model has a choice. Cleaning the text is
  the caller's work.
- `Text::complete` is false when the model reports that it stopped before
  the end of the sound. The text so far is returned, never dropped.
- `transcribe_until` stops when its `Cancel` is used from another thread.

## Errors

`SpeechError::code` is stable:

| Code | When |
| --- | --- |
| `speech.model` | a model file is missing, damaged or of the wrong kind |
| `speech.language` | the model does not know the language |
| `speech.too_short`, `speech.too_long`, `speech.bad_audio` | the sound is refused |
| `speech.cancelled` | the caller stopped it |
| `speech.failed` | the model failed while it worked |

## One ggml per process

The speech library contains its own copy of ggml. It must not be linked
into a process that links another one, such as the chat model's server.
