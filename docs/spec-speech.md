# Isonomic Inference: speech to text

What `crates/speech` and `crates/speech-client` are supposed to do. What is built is in
[status.md](status.md).

## Purpose

Turn what a person says into text on their own computer. Sound stays in
memory: this crate never writes it to disk and never uses the network.

## Sound

16 kHz, one channel, `f32` from -1 to 1. `audio::from_i16` converts 16-bit
samples. One call takes 20 ms to 30 minutes, less when the model has its
own limit; a sample that is not a number is refused.

## Models

In the catalogue (`crates/library/models/speech.json`), each pinned to a
commit, with the SHA-256 of a real download:

| Entry | Capability | Size | Licence |
| --- | --- | --- | --- |
| `cohere-transcribe-2.0-nano-q8-0` | `transcription` | 528 MB | Apache-2.0 |
| `cohere-transcribe-2.0-nano-q4-k-m` | `transcription` | 335 MB | Apache-2.0 |
| `silero-vad-v6.2-f32` | `speech_detection` | 1.2 MB | MIT |

Q8 is the one to use; Q4 is a smaller file. The model knows ar, de, el,
en, es, fr, it, ja, ko, nl, pl, pt, vi and zh. These are not models for the
model server.

`examples/transcribe.rs` runs a WAV file through the runner, and
`examples/dictate.rs` through the worker, as the engine does.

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

- If scoring failed, the sound that was not scored comes back as one
  segment, which may be longer.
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

## The worker

`isonomic-speech-worker` is the runner and the segments as a process behind
the supervisor of `crates/worker`. The engine uses `isonomic-speech-client`,
which does not contain the speech library.

```rust
let worker = SpeechWorker::new(&files, gate);
worker.prepare().await?;                                  // optional
let mut stream = worker.open("en", Rules::Dictation).await?;
let heard = stream.feed(&samples).await?;                 // 16-bit, 16 kHz
let rest = stream.finish().await?;
```

- The worker listens on loopback only and refuses any other address. Every
  request but `GET /health` needs the secret of the launch, which the
  supervisor passes in `ISONOMIC_SPEECH_KEY`. The messages are in
  `crates/speech-client/src/wire.rs`.
- It makes no connection, writes no sound to disk and logs no words: the
  speech library's own log is off.
- `feed` returns what was transcribed since the last call and never waits
  for text. `finish` waits for all that is left. What comes back is
  `Heard`: text, sound lost because more than 60 s waited, or a segment the
  model failed on. The stream goes on after either. Results come in the
  order they became known, so lost sound can come before earlier text: sort
  by `start_ms`.
- A result is repeated until the client has received it, so a `feed` that is
  dropped half way loses no text.
- When the detection fails, `feed` answers `speech.detection` and the stream
  takes no more sound; `finish` still returns the text of what it had.
- One thread transcribes for all streams, which take turns by segment. At
  most 8 streams are open. One without a request for 60 s is dropped with
  its sound; one that is being finished is not.
- A model that is at one step for 2 minutes is stuck: `GET /health` then
  fails, and the supervisor ends and restarts the worker.
- The memory gate is asked about both model files. The worker stays loaded
  while a stream exists.
- When the worker dies, requests in progress fail with `speech.failed` and
  the supervisor restarts it by its own rules. Streams of the old process
  stay failed and send nothing more: their sound was in its memory. Open a
  new one.

## Errors

`SpeechError::code` is stable:

| Code | When |
| --- | --- |
| `speech.model` | a model file is missing, damaged or of the wrong kind |
| `speech.language` | the model does not know the language |
| `speech.too_short`, `speech.too_long`, `speech.bad_audio` | the sound is refused |
| `speech.cancelled` | the caller stopped it |
| `speech.failed` | the model, or the worker, failed while it worked |
| `speech.detection` | the detection failed; `finish` returns the rest |
| `speech.unavailable` | the worker could not be started |
| `speech.busy`, `speech.unknown_stream`, `speech.ended` | too many streams, a stream that was dropped, a stream that takes no more sound |
| `speech.unauthorized`, `speech.loading`, `speech.request` | a request the client never makes by itself |

## One ggml per process

The speech library contains its own copy of ggml. It must not be linked
into a process that links another one, such as the chat model's server.
