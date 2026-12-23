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

## Segments

```rust
let speech = Speech::load(&SpeechModels::new(text).with_detection(detection))?;
let mut listener = speech.listen(SegmentRules::dictation())?;
for segment in listener.feed(&pcm)? { /* transcribe segment.pcm */ }
for segment in listener.finish() { /* the key was let go */ }
```

A second, small model gives one probability of speech per frame of 32 ms.
`Listener` feeds it and cuts by these rules, so that most of a long
dictation is already text when it ends.

| Rule | Value |
| --- | --- |
| Speech starts | 0.5 or more for 3 frames; the segment begins 200 ms before them |
| Speech ends, dictation | under 0.35 for 800 ms, or the sound is over |
| Speech ends, meeting | under 0.35 for 600 ms |
| Silence kept at the end | 200 ms |
| Longest segment | 15 s, cut in the quietest frame of its last 3 s |
| Shortest kept | 250 ms of speech, lead and tail not counted |

- Segments never overlap. A segment that goes on from a cut begins where
  the cut was; it is kept however short its speech is, since it may be the
  end of a word, and dropped if it holds none.
- How the sound is divided into calls does not change the segments.
- The rules are pure (`Segmenter`): no model and no clock.
- `Waiting` holds the segments of one source that are not transcribed yet,
  at most 60 s of sound. Past that the oldest are dropped and returned as
  `Lost`, for the caller to report.
- If the detection model fails, `feed` returns the error and `finish`
  returns the sound that was not scored, as speech.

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
