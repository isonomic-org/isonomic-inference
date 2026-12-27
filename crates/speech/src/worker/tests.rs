// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The worker's streams, its HTTP surface, and the worker as a process
//! behind the supervisor, with a stand-in for the models.
//!
//! The stand-in detector takes a frame for speech when its first sample is
//! not zero. The stand-in recogniser answers with the loudest sample of the
//! segment, so a test can tell segments apart, and waits when that is
//! [`HANG`].

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use isonomic_inference_core::{FixedGate, ManualClock, SystemClock};
use isonomic_inference_testkit::{process_gone, pump_until, wait_until, write_model};
use isonomic_speech_client::wire::{Heard, Rules, KEY_ENV};
use isonomic_speech_client::{worker_spec, SpeechWorker, WorkerFiles};
use isonomic_worker::{ServiceState, WorkerSupervisor};
use tokio::net::TcpListener;
use transcribe_cpp::CancelToken;

use super::hub::{Hub, Refusal, MAX_STREAMS, STALE_AFTER, STUCK_AFTER, SWEEP_EVERY};
use super::serve;
use crate::engine::{Detection, Detector, Heard as Words, Recogniser};
use crate::error::SpeechError;
use crate::segment::FRAME_SAMPLES;
use crate::speech::Speech;

/// A loudness the stand-in recogniser does not finish with by itself.
const HANG: i16 = 9;
/// What it writes when it starts to wait.
const WORKING: &str = "stand-in: working";
/// A loudness the stand-in detector fails on, and one it waits at.
const NO_DETECTION: i16 = 7;
const DETECTION_HANGS: i16 = 6;
/// A loudness the recogniser fails on.
const FAIL: i16 = 8;

/// Lets a hanging transcription go on.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    changed: Condvar,
}

impl Gate {
    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.changed.notify_all();
    }

    fn wait(&self) {
        let open = self.open.lock().unwrap();
        drop(self.changed.wait_while(open, |open| !*open).unwrap());
    }
}

struct Fake {
    languages: Vec<String>,
    gate: Arc<Gate>,
}

impl Recogniser for Fake {
    fn languages(&self) -> &[String] {
        &self.languages
    }

    fn run(&mut self, pcm: &[f32], _: &str, cancel: &CancelToken) -> Result<Words, SpeechError> {
        let loudest = pcm.iter().fold(0.0, |a: f32, b| a.max(*b));
        let level = (loudest * 32_768.0).round() as i16;
        if level == HANG {
            println!("{WORKING}");
            self.gate.wait();
        }
        if cancel.is_cancelled() {
            return Err(SpeechError::Cancelled);
        }
        if level == FAIL {
            return Err(SpeechError::Failed("stand-in".into()));
        }
        Ok(Words {
            text: format!("level {level}"),
            complete: true,
        })
    }
}

struct FakeDetection(Arc<Gate>);

struct FakeDetector(Vec<f32>, Arc<Gate>);

impl Detection for FakeDetection {
    fn detector(&self) -> Result<Box<dyn Detector>, SpeechError> {
        Ok(Box::new(FakeDetector(Vec::new(), Arc::clone(&self.0))))
    }
}

impl Detector for FakeDetector {
    fn feed(&mut self, pcm: &[f32]) -> Result<Vec<f32>, SpeechError> {
        let level = pcm.first().map_or(0, |s| (s * 32_768.0).round() as i16);
        if level == NO_DETECTION {
            return Err(SpeechError::Failed("stand-in".into()));
        }
        if level == DETECTION_HANGS {
            self.1.wait();
        }
        self.0.extend(pcm);
        let whole = self.0.len() / FRAME_SAMPLES * FRAME_SAMPLES;
        let frames: Vec<f32> = self.0.drain(..whole).collect();
        let score = |f: &[f32]| if f[0] == 0.0 { 0.0 } else { 1.0 };
        Ok(frames.chunks(FRAME_SAMPLES).map(score).collect())
    }

    fn flush(&mut self) -> Result<Vec<f32>, SpeechError> {
        Ok(Vec::new())
    }
}

fn speech(gate: &Arc<Gate>) -> Speech {
    Speech::with_recogniser(Fake {
        languages: vec!["en".into()],
        gate: Arc::clone(gate),
    })
    .and_detection(FakeDetection(Arc::clone(gate)))
}

/// About a second of speech at `level`, then as much silence.
fn said(level: i16) -> Vec<i16> {
    let mut pcm = vec![level; FRAME_SAMPLES * 30];
    pcm.extend(vec![0; FRAME_SAMPLES * 30]);
    pcm
}

fn floats(pcm: &[i16]) -> Vec<f32> {
    crate::audio::from_i16(pcm)
}

fn texts(heard: &[Heard]) -> Vec<String> {
    let text = |h: &Heard| match h {
        Heard::Text { text, .. } => text.clone(),
        Heard::Lost { start_ms, end_ms } => format!("lost {start_ms} to {end_ms}"),
        Heard::Failed { code, .. } => code.clone(),
    };
    heard.iter().map(text).collect()
}

fn count(heard: &[Heard]) -> u64 {
    heard.len() as u64
}

struct Running {
    hub: Arc<Hub>,
    gate: Arc<Gate>,
    clock: Arc<ManualClock>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.gate.open();
        self.hub.close();
    }
}

fn hub() -> Running {
    let gate = Arc::new(Gate::default());
    let clock = Arc::new(ManualClock::new());
    let hub = Hub::start(speech(&gate), clock.clone()).unwrap();
    Running { hub, gate, clock }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_segment_comes_back_once_and_in_order() {
    let run = hub();
    let id = run.hub.open("en-GB", Rules::Dictation).unwrap();
    let mut heard = Vec::new();
    for level in 1..=5 {
        heard.extend(
            run.hub
                .feed(id, count(&heard), &floats(&said(level)))
                .unwrap()
                .heard,
        );
    }
    let speaking = run
        .hub
        .feed(id, count(&heard), &floats(&[10; FRAME_SAMPLES * 20]));
    let progress = speaking.unwrap();
    assert!(progress.speaking);
    heard.extend(progress.heard);
    run.hub.end(id).unwrap();
    heard.extend(run.hub.drained(id, count(&heard)).await.unwrap().heard);
    let want = [1, 2, 3, 4, 5, 10].map(|n| format!("level {n}"));
    assert_eq!(texts(&heard), want);
    assert_eq!(run.hub.feed(id, 0, &[]), Err(Refusal::UnknownStream));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_segment_the_model_fails_on_does_not_end_the_stream() {
    let run = hub();
    let id = run.hub.open("en", Rules::Meeting).unwrap();
    let mut heard = Vec::new();
    for level in [1, FAIL, 2] {
        heard.extend(
            run.hub
                .feed(id, count(&heard), &floats(&said(level)))
                .unwrap()
                .heard,
        );
    }
    run.hub.end(id).unwrap();
    heard.extend(run.hub.drained(id, count(&heard)).await.unwrap().heard);
    assert_eq!(texts(&heard), ["level 1", "speech.failed", "level 2"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn sound_past_a_minute_of_waiting_is_reported_lost() {
    let run = hub();
    let id = run.hub.open("en", Rules::Dictation).unwrap();
    run.hub.feed(id, 0, &floats(&said(HANG))).unwrap();
    wait_until("the segment to start", || run.hub.transcribing()).await;
    let mut heard = Vec::new();
    // About 1.2 s wait of each.
    for _ in 0..60 {
        heard.extend(
            run.hub
                .feed(id, count(&heard), &floats(&said(1)))
                .unwrap()
                .heard,
        );
    }
    let lost = texts(&heard);
    assert!(!lost.is_empty() && lost.iter().all(|l| l.starts_with("lost")));
    run.gate.open();
    run.hub.end(id).unwrap();
    let rest = run.hub.drained(id, count(&heard)).await.unwrap().heard;
    assert_eq!(lost.len() + rest.len(), 61);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_stream_frees_the_model_for_the_others() {
    let run = hub();
    let first = run.hub.open("en", Rules::Dictation).unwrap();
    run.hub.feed(first, 0, &floats(&said(HANG))).unwrap();
    run.hub.feed(first, 0, &floats(&said(1))).unwrap();
    let second = run.hub.open("en", Rules::Dictation).unwrap();
    run.hub.feed(second, 0, &floats(&said(2))).unwrap();
    // Someone waits for the first when it is dropped: they are told.
    let hub = Arc::clone(&run.hub);
    let waiter = tokio::spawn(async move { hub.drained(first, 0).await });
    wait_until("the request to start", || run.hub.calls(first) == 1).await;
    run.hub.discard(first).unwrap();
    assert_eq!(waiter.await.unwrap(), Err(Refusal::UnknownStream));
    run.gate.open();
    run.hub.end(second).unwrap();
    let heard = run.hub.drained(second, 0).await.unwrap().heard;
    assert_eq!(texts(&heard), ["level 2"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn streams_are_limited_and_abandoned_ones_are_dropped() {
    let run = hub();
    let ids: Vec<u64> = (0..MAX_STREAMS)
        .map(|_| run.hub.open("en", Rules::Dictation).unwrap())
        .collect();
    let refused = run.hub.open("en", Rules::Dictation);
    assert_eq!(refused, Err(Refusal::TooManyStreams));
    let unknown = run.hub.open("sv", Rules::Dictation);
    assert!(matches!(
        unknown,
        Err(Refusal::Speech(SpeechError::Language(_)))
    ));
    // One is being finished, however long its text takes.
    run.hub.feed(ids[0], 0, &floats(&said(HANG))).unwrap();
    run.hub.end(ids[0]).unwrap();
    let hub = Arc::clone(&run.hub);
    let id = ids[0];
    let finishing = tokio::spawn(async move { hub.drained(id, 0).await });
    wait_until("the request to start", || run.hub.calls(id) == 1).await;
    let hub = Arc::clone(&run.hub);
    let sweeping = tokio::spawn(async move { hub.sweep().await });
    let steps = STALE_AFTER.as_secs() / SWEEP_EVERY.as_secs() + 1;
    for _ in 0..steps {
        wait_until("the sweep to wait", || run.clock.sleepers() == 1).await;
        run.clock.advance(SWEEP_EVERY);
    }
    wait_until("the sweep", || run.hub.open_streams() == 1).await;
    run.gate.open();
    let heard = finishing.await.unwrap().unwrap().heard;
    assert_eq!(texts(&heard), ["level 9"]);
    sweeping.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_that_hangs_makes_the_worker_unhealthy() {
    let run = hub();
    let id = run.hub.open("en", Rules::Dictation).unwrap();
    run.hub.feed(id, 0, &floats(&said(HANG))).unwrap();
    wait_until("the segment to start", || run.hub.transcribing()).await;
    run.clock.advance(STUCK_AFTER - Duration::from_secs(1));
    assert!(run.hub.healthy());
    run.clock.advance(Duration::from_secs(1));
    assert!(!run.hub.healthy());
    // A stream that is dropped does not hide it.
    run.hub.discard(id).unwrap();
    assert!(!run.hub.healthy());
    run.gate.open();
    wait_until("the segment to end", || !run.hub.transcribing()).await;
    assert!(run.hub.healthy());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_detector_that_hangs_is_seen_after_its_stream_is_dropped() {
    let run = hub();
    let id = run.hub.open("en", Rules::Dictation).unwrap();
    let hub = Arc::clone(&run.hub);
    let step = move || hub.feed(id, 0, &floats(&said(DETECTION_HANGS)));
    let feeding = tokio::task::spawn_blocking(step);
    wait_until("the detection to start", || run.hub.detections() == 1).await;
    run.clock.advance(STUCK_AFTER);
    run.hub.discard(id).unwrap();
    assert!(!run.hub.healthy());
    run.gate.open();
    feeding.await.unwrap().unwrap();
    assert!(run.hub.healthy());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_result_is_repeated_until_the_caller_has_it() {
    let run = hub();
    let id = run.hub.open("en", Rules::Dictation).unwrap();
    run.hub.feed(id, 0, &floats(&said(1))).unwrap();
    let got = |seen| texts(&run.hub.feed(id, seen, &[]).unwrap().heard);
    wait_until("the text", || !got(0).is_empty()).await;
    assert_eq!(got(0), ["level 1"]);
    assert!(got(1).is_empty());
    // It is gone now, and a count that is too high does no harm.
    assert!(got(0).is_empty());
    assert!(got(u64::MAX).is_empty());
    run.hub.feed(id, 1, &floats(&said(2))).unwrap();
    run.hub.end(id).unwrap();
    let rest = run.hub.drained(id, 1).await.unwrap().heard;
    assert_eq!(texts(&rest), ["level 2"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_loopback_and_only_with_a_secret() {
    let load = || Err(SpeechError::Model("not reached".into()));
    for (address, key) in [("0.0.0.0:0", "k"), ("127.0.0.1:0", "")] {
        let listener = TcpListener::bind(address).await.unwrap();
        let clock = Arc::new(ManualClock::new());
        let served = serve(listener, key.into(), clock, load).await;
        assert!(matches!(served, Err(SpeechError::Failed(_))), "{address}");
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let served = serve(listener, "k".into(), Arc::new(ManualClock::new()), load);
    let model = SpeechError::Model("not reached".into());
    assert_eq!(served.await, Err(model));
}

/// The worker process itself, when the supervisor starts this test binary
/// with an address as the last argument. Otherwise it does nothing.
#[test]
fn stand_in_worker() {
    let (Ok(key), Some(address)) = (std::env::var(KEY_ENV), std::env::args().next_back()) else {
        return;
    };
    let address: std::net::SocketAddr = address.parse().expect("an address");
    // The test harness may have begun a line of its own.
    println!();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let served = runtime.block_on(async {
        let listener = TcpListener::bind(address).await.unwrap();
        let load = || Ok(speech(&Arc::new(Gate::default())));
        serve(listener, key, Arc::new(SystemClock), load).await
    });
    panic!("the worker ended: {served:?}");
}

struct Supervised {
    worker: SpeechWorker,
    clock: Arc<ManualClock>,
    _dir: tempfile::TempDir,
}

/// The worker above behind the real supervisor.
fn supervised() -> Supervised {
    let dir = tempfile::tempdir().unwrap();
    let model = write_model(dir.path());
    let mut spec = worker_spec(&WorkerFiles {
        binary: std::env::current_exe().unwrap(),
        text: model.clone(),
        detection: model,
    });
    spec.args = Arc::new(|addr| {
        let name = "worker::tests::stand_in_worker";
        let address = addr.to_string();
        ["--exact", "--nocapture", name, &address]
            .map(Into::into)
            .to_vec()
    });
    let clock = Arc::new(ManualClock::new());
    let gate = Arc::new(FixedGate::unlimited());
    let supervisor = WorkerSupervisor::with_clock(spec, gate, clock.clone());
    Supervised {
        worker: SpeechWorker::with_supervisor(Arc::new(supervisor)),
        clock,
        _dir: dir,
    }
}

impl Supervised {
    /// Start the worker, moving the clock for its health probes.
    async fn prepare(&self) {
        let healthy = || self.worker.supervisor().state() == ServiceState::Healthy;
        let step = Duration::from_millis(100);
        let pump = pump_until("the worker to start", &self.clock, step, healthy);
        let (prepared, ()) = tokio::join!(self.worker.prepare(), pump);
        prepared.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sound_becomes_text_through_the_worker_process() {
    let run = supervised();
    run.prepare().await;
    let mut stream = run.worker.open("en-US", Rules::Dictation).await.unwrap();
    let mut heard = Vec::new();
    // As a microphone gives it: 20 ms at a time.
    for piece in said(3).chunks(320) {
        heard.extend(stream.feed(piece).await.unwrap());
    }
    heard.extend(stream.feed(&[4; FRAME_SAMPLES * 20]).await.unwrap());
    assert!(stream.speaking());
    heard.extend(stream.finish().await.unwrap());
    assert_eq!(texts(&heard), ["level 3", "level 4"]);
    let Heard::Text {
        end_ms, language, ..
    } = &heard[0]
    else {
        panic!("{heard:?}");
    };
    assert_eq!((*end_ms, language.as_str()), (30 * 32 + 200, "en"));

    // More than one request's worth of sound, and a stream that is dropped.
    let mut stream = run.worker.open("en", Rules::Meeting).await.unwrap();
    let long = vec![0; isonomic_speech_client::wire::MAX_AUDIO_BYTES];
    assert!(stream.feed(&long).await.unwrap().is_empty());
    // Text is fetched without new sound too.
    let mut heard = stream.feed(&said(2)).await.unwrap();
    for _ in 0..1000 {
        if !heard.is_empty() {
            break;
        }
        heard.extend(stream.feed(&[]).await.unwrap());
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(texts(&heard), ["level 2"]);
    stream.cancel().await.unwrap();

    // The detection fails: what was said before it still becomes text.
    let mut stream = run.worker.open("en", Rules::Meeting).await.unwrap();
    let mut heard = stream.feed(&said(3)).await.unwrap();
    let failure = stream.feed(&[NO_DETECTION; 320]).await.unwrap_err();
    assert_eq!(failure.code(), "speech.detection");
    heard.extend(stream.finish().await.unwrap());
    assert_eq!(texts(&heard), ["level 3"]);

    let refused = run.worker.open("sv", Rules::Dictation).await;
    assert_eq!(refused.err().unwrap().code(), "speech.language");
    run.worker.supervisor().stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_killed_while_it_works_is_restarted_once_and_the_caller_told() {
    let run = supervised();
    run.prepare().await;
    let supervisor = Arc::clone(run.worker.supervisor());
    let mut stream = run.worker.open("en", Rules::Dictation).await.unwrap();
    let mut other = run.worker.open("en", Rules::Dictation).await.unwrap();
    stream.feed(&said(HANG)).await.unwrap();
    let finishing = tokio::spawn(stream.finish());
    let working = || supervisor.last_logs().iter().any(|l| l.contains(WORKING));
    wait_until("the worker to transcribe", working).await;
    assert!(!finishing.is_finished());
    let pid = supervisor.pid().await.unwrap();
    let killed = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status();
    assert!(killed.unwrap().success());
    let failure = finishing.await.unwrap().unwrap_err();
    assert_eq!(failure.code(), "speech.failed");
    wait_until("the worker to be gone", || process_gone(pid)).await;
    // The clock stands still, so it is not restarted yet. Whatever takes its
    // port meanwhile gets nothing.
    let address = supervisor.endpoint().await.unwrap().addr.tcp().unwrap();
    let stranger = TcpListener::bind(address).await.unwrap();
    while supervisor.pid().await.is_some() {
        tokio::task::yield_now().await;
    }
    let failure = other.feed(&said(1)).await.unwrap_err();
    assert_eq!(failure.code(), "speech.failed");
    let called = tokio::time::timeout(Duration::from_millis(50), stranger.accept());
    assert!(called.await.is_err());
    drop(stranger);

    let restarted =
        || supervisor.restart_total() == 1 && supervisor.state() == ServiceState::Healthy;
    let step = Duration::from_millis(100);
    pump_until("the restart", &run.clock, step, restarted).await;
    assert_ne!(supervisor.pid().await, Some(pid));
    // A stream of the worker that died stays failed; a new one works.
    assert_eq!(
        other.feed(&[0; 320]).await.unwrap_err().code(),
        "speech.failed"
    );
    let mut stream = run.worker.open("en", Rules::Dictation).await.unwrap();
    let mut heard = stream.feed(&said(5)).await.unwrap();
    heard.extend(stream.finish().await.unwrap());
    assert_eq!(texts(&heard), ["level 5"]);
    assert_eq!(supervisor.restart_total(), 1);
    supervisor.stop().await;
}
