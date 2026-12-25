// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The open streams, and the one thread that transcribes for all of them.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use isonomic_inference_core::Clock;
use isonomic_speech_client::wire::{Heard, Progress, Rules};
use tokio::sync::Notify;

use crate::engine::Detection;
use crate::error::SpeechError;
use crate::language;
use crate::listener::Listener;
use crate::segment::{Segment, SegmentRules};
use crate::speech::{Cancel, Speech, Text};
use crate::waiting::{Lost, Waiting};

/// How many streams may be open: both sides of a call and a dictation, with
/// room for some that were abandoned.
pub(super) const MAX_STREAMS: usize = 8;

/// A stream nobody has asked about for this long is dropped with its sound.
pub(super) const STALE_AFTER: Duration = Duration::from_secs(60);

/// How often stale streams are looked for.
pub(super) const SWEEP_EVERY: Duration = Duration::from_secs(15);

/// A step of a model that takes this long is stuck: the longest segment is
/// 15 s of sound. The worker then reports itself as not healthy, and the
/// supervisor ends and restarts it.
pub(super) const STUCK_AFTER: Duration = Duration::from_secs(120);

/// Why a request was refused.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    Speech(SpeechError),
    /// The request itself is wrong.
    Unreadable(&'static str),
    /// More sound than one request may carry.
    TooLarge,
    TooManyStreams,
    UnknownStream,
    /// The stream takes no more sound: it is being finished, or its
    /// detection failed.
    Ended,
    /// The detection model failed. The stream takes no more sound, but the
    /// text of what it had can still be waited for.
    Detection(SpeechError),
}

/// What a stream's own requests share.
struct Shared {
    /// `None` once the stream takes no more sound.
    listener: Mutex<Option<Listener>>,
    /// Signalled when a segment is done or the stream is gone.
    changed: Notify,
    cancel: Cancel,
}

struct Stream {
    shared: Arc<Shared>,
    language: String,
    waiting: Waiting,
    /// What the caller has not said it received.
    heard: Vec<Heard>,
    /// How many the caller said it received.
    seen: u64,
    /// One of its segments is being transcribed.
    running: bool,
    /// Requests in progress.
    calls: usize,
    last_call: Instant,
    /// When it was last given its turn, as a count of turns.
    turn: u64,
}

impl Stream {
    /// Forget the first `seen` results of the stream, return the others.
    fn after(&mut self, seen: u64) -> Vec<Heard> {
        let new = usize::try_from(seen.saturating_sub(self.seen)).unwrap_or(usize::MAX);
        let new = new.min(self.heard.len());
        self.heard.drain(..new);
        self.seen += new as u64;
        self.heard.clone()
    }
}

#[derive(Default)]
struct State {
    streams: BTreeMap<u64, Stream>,
    opened: u64,
    turns: u64,
    /// Since when a segment is being transcribed.
    transcribing: Option<Instant>,
    /// Since when the detection model works, by stream. Not kept in the
    /// stream: dropping that does not end the work.
    detecting: BTreeMap<u64, Instant>,
    closed: bool,
}

pub(super) struct Hub {
    detection: Arc<dyn Detection>,
    languages: Vec<String>,
    clock: Arc<dyn Clock>,
    state: Mutex<State>,
    /// Signalled when there is a segment to transcribe.
    work: Condvar,
}

/// The detection model is at work while this exists.
struct Detecting<'a>(&'a Hub, u64);

impl Drop for Detecting<'_> {
    fn drop(&mut self) {
        self.0.state().detecting.remove(&self.1);
    }
}

/// Counts a request on a stream, so that it is not stale meanwhile.
struct Call<'a> {
    hub: &'a Hub,
    id: u64,
    shared: Arc<Shared>,
}

impl Drop for Call<'_> {
    fn drop(&mut self) {
        let now = self.hub.clock.now();
        if let Some(stream) = self.hub.state().streams.get_mut(&self.id) {
            stream.calls -= 1;
            stream.last_call = now;
        }
    }
}

impl Hub {
    /// Start the thread that transcribes. It ends with [`close`](Self::close).
    pub fn start(speech: Speech, clock: Arc<dyn Clock>) -> Result<Arc<Self>, SpeechError> {
        let hub = Arc::new(Self {
            detection: speech.detection()?,
            languages: speech.languages().to_vec(),
            clock,
            state: Mutex::default(),
            work: Condvar::new(),
        });
        let worker = Arc::clone(&hub);
        std::thread::Builder::new()
            .name("speech".into())
            .spawn(move || {
                let _fatal = AbortOnPanic;
                worker.transcribe_all(speech);
            })
            .map_err(|e| SpeechError::Failed(e.to_string()))?;
        Ok(hub)
    }

    /// Whether no model has been at one step for too long.
    pub fn healthy(&self) -> bool {
        let now = self.clock.now();
        let state = self.state();
        let mut since = state.detecting.values().copied().chain(state.transcribing);
        !since.any(|since| now.saturating_duration_since(since) >= STUCK_AFTER)
    }

    fn detecting(&self, id: u64) -> Detecting<'_> {
        let now = self.clock.now();
        self.state().detecting.insert(id, now);
        Detecting(self, id)
    }

    pub fn close(&self) {
        self.state().closed = true;
        self.work.notify_all();
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("streams lock")
    }

    pub fn open(&self, asked: &str, rules: Rules) -> Result<u64, Refusal> {
        let language = language::resolve(asked, &self.languages).map_err(Refusal::Speech)?;
        let rules = match rules {
            Rules::Dictation => SegmentRules::dictation(),
            Rules::Meeting => SegmentRules::meeting(),
        };
        let detector = self.detection.detector().map_err(Refusal::Speech)?;
        let stream = Stream {
            shared: Arc::new(Shared {
                listener: Mutex::new(Some(Listener::new(detector, rules))),
                changed: Notify::new(),
                cancel: Cancel::new(),
            }),
            language,
            waiting: Waiting::default(),
            heard: Vec::new(),
            seen: 0,
            running: false,
            calls: 0,
            last_call: self.clock.now(),
            turn: 0,
        };
        let mut state = self.state();
        if state.streams.len() >= MAX_STREAMS {
            return Err(Refusal::TooManyStreams);
        }
        state.opened += 1;
        let id = state.opened;
        state.streams.insert(id, stream);
        Ok(id)
    }

    fn call(&self, id: u64) -> Result<Call<'_>, Refusal> {
        let mut state = self.state();
        let stream = state.streams.get_mut(&id).ok_or(Refusal::UnknownStream)?;
        stream.calls += 1;
        Ok(Call {
            hub: self,
            id,
            shared: Arc::clone(&stream.shared),
        })
    }

    /// Add sound. Blocks for the detection model, not for the text. The
    /// caller has received `seen` results; it gets those after them, and
    /// gets them again until it says so: an answer may not reach it.
    pub fn feed(&self, id: u64, seen: u64, pcm: &[f32]) -> Result<Progress, Refusal> {
        let call = self.call(id)?;
        let mut listener = call.shared.listener.lock().expect("listener lock");
        let open = listener.as_mut().ok_or(Refusal::Ended)?;
        let _detecting = self.detecting(id);
        match open.feed(pcm) {
            Ok(segments) => {
                let speaking = open.speaking();
                self.queue(id, segments);
                let heard = self.heard(id, seen);
                Ok(Progress { heard, speaking })
            }
            Err(e) => {
                // What was being said is still transcribed.
                let rest = listener.take().map(Listener::finish);
                self.queue(id, rest.unwrap_or_default());
                Err(Refusal::Detection(e))
            }
        }
    }

    /// No more sound: queue what was being said. Blocks for the detection
    /// model. [`drained`](Self::drained) then waits for the text.
    pub fn end(&self, id: u64) -> Result<(), Refusal> {
        let call = self.call(id)?;
        let mut listener = call.shared.listener.lock().expect("listener lock");
        let _detecting = self.detecting(id);
        let rest = listener.take().map(Listener::finish);
        self.queue(id, rest.unwrap_or_default());
        Ok(())
    }

    /// Wait until every segment is done, close the stream and return what
    /// comes after the `seen` results the caller has received.
    pub async fn drained(&self, id: u64, seen: u64) -> Result<Progress, Refusal> {
        let call = self.call(id)?;
        loop {
            // Made before the check, so a signal in between is not missed.
            let changed = call.shared.changed.notified();
            {
                let mut state = self.state();
                let stream = state.streams.get(&id).ok_or(Refusal::UnknownStream)?;
                if !stream.running && stream.waiting.is_empty() {
                    let stream = state.streams.remove(&id);
                    return Ok(Progress {
                        heard: stream.map(|mut s| s.after(seen)).unwrap_or_default(),
                        speaking: false,
                    });
                }
            }
            changed.await;
        }
    }

    /// Drop a stream, its sound and its text.
    pub fn discard(&self, id: u64) -> Result<(), Refusal> {
        let stream = self.state().streams.remove(&id);
        let stream = stream.ok_or(Refusal::UnknownStream)?;
        stream.shared.cancel.cancel();
        stream.shared.changed.notify_waiters();
        Ok(())
    }

    /// Drop the streams nobody asks about any more, again and again.
    pub async fn sweep(&self) {
        loop {
            self.clock.sleep(SWEEP_EVERY).await;
            let now = self.clock.now();
            // Under one lock: a request that has begun keeps its stream.
            self.state().streams.retain(|_, stream| {
                let idle = now.saturating_duration_since(stream.last_call);
                let keep = stream.calls > 0 || idle < STALE_AFTER;
                if !keep {
                    stream.shared.cancel.cancel();
                }
                keep
            });
        }
    }

    #[cfg(test)]
    pub fn calls(&self, id: u64) -> usize {
        self.state().streams.get(&id).map_or(0, |s| s.calls)
    }

    #[cfg(test)]
    pub fn detections(&self) -> usize {
        self.state().detecting.len()
    }

    #[cfg(test)]
    pub fn transcribing(&self) -> bool {
        self.state().transcribing.is_some()
    }

    #[cfg(test)]
    pub fn open_streams(&self) -> usize {
        self.state().streams.len()
    }

    fn queue(&self, id: u64, segments: Vec<Segment>) {
        let mut state = self.state();
        let Some(stream) = state.streams.get_mut(&id) else {
            return;
        };
        for segment in segments {
            let lost = stream.waiting.push(segment);
            stream.heard.extend(lost.into_iter().map(lost_sound));
        }
        self.work.notify_all();
    }

    fn heard(&self, id: u64, seen: u64) -> Vec<Heard> {
        let mut state = self.state();
        let stream = state.streams.get_mut(&id);
        stream.map(|s| s.after(seen)).unwrap_or_default()
    }

    fn transcribe_all(&self, mut speech: Speech) {
        while let Some((id, segment, language, cancel)) = self.next() {
            let outcome = speech.transcribe_until(&segment.pcm, &language, &cancel);
            let mut state = self.state();
            state.transcribing = None;
            if let Some(stream) = state.streams.get_mut(&id) {
                stream.running = false;
                stream.heard.push(result(&segment, outcome));
                stream.shared.changed.notify_waiters();
            }
        }
    }

    /// Wait for a segment. Streams take turns; `None` once closed.
    fn next(&self) -> Option<(u64, Segment, String, Cancel)> {
        let mut state = self.state();
        loop {
            let now = self.clock.now();
            if state.closed {
                return None;
            }
            state.turns += 1;
            let turn = state.turns;
            let ready = state
                .streams
                .iter_mut()
                .filter(|(_, s)| !s.waiting.is_empty());
            if let Some((id, stream)) = ready.min_by_key(|(_, s)| s.turn) {
                if let Some(segment) = stream.waiting.pop() {
                    stream.running = true;
                    stream.turn = turn;
                    let cancel = stream.shared.cancel.clone();
                    let language = stream.language.clone();
                    let id = *id;
                    state.transcribing = Some(now);
                    return Some((id, segment, language, cancel));
                }
            }
            state = self.work.wait(state).expect("streams lock");
        }
    }
}

/// A thread that died would leave every caller waiting for ever while the
/// worker still looks healthy. End the process: it is restarted.
struct AbortOnPanic;

impl Drop for AbortOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            std::process::abort();
        }
    }
}

fn lost_sound(lost: Lost) -> Heard {
    Heard::Lost {
        start_ms: lost.start_ms,
        end_ms: lost.end_ms,
    }
}

fn result(segment: &Segment, outcome: Result<Text, SpeechError>) -> Heard {
    let (start_ms, end_ms) = (segment.start_ms(), segment.end_ms());
    match outcome {
        Ok(text) => Heard::Text {
            start_ms,
            end_ms,
            text: text.text,
            language: text.language,
            complete: text.complete,
            cut: segment.cut,
        },
        Err(e) => Heard::Failed {
            start_ms,
            end_ms,
            code: e.code().to_string(),
            message: e.to_string(),
        },
    }
}
