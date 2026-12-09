// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The task that owns a supervised worker. It alone launches, probes,
//! restarts and stops the process, one event at a time, so a start, a stop,
//! a crash restart and an idle unload never act on the worker at once.
//! Callers send it a [`Command`] and wait for the answer.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use isonomic_inference_core::Sleep;
use tokio::sync::{mpsc, oneshot};

mod upkeep;

use crate::launch::{admit, launch, probe, Launch};
use crate::metrics::{StateChange, StateReason};
use crate::process;
use crate::spec::WorkerError;
use crate::state::ServiceState;
use crate::supervisor::{push_log, touch, Endpoint, Shared, View};

/// Restart window for the circuit breaker (more than 5 restarts in 10 minutes).
pub const BREAKER_WINDOW: Duration = Duration::from_secs(600);

/// Launches of one start that may be retried because their port was taken.
pub const MAX_PORT_RETRIES: u32 = 3;

type Waiter = oneshot::Sender<Result<Endpoint, WorkerError>>;
type Probe = Pin<Box<dyn Future<Output = bool> + Send>>;

pub(crate) enum Command {
    /// Answer with the endpoint once the worker is healthy.
    Start(Waiter),
    /// Answer once the worker is gone.
    Stop(oneshot::Sender<()>),
    /// A caller stopped waiting for a start.
    Abandoned,
    /// Answer once the worker is gone; stop it once no request is in flight.
    Unload(oneshot::Sender<()>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    /// A launch is being probed until healthy. `Restart` when the launch
    /// replaces a worker that crashed.
    Starting {
        restart: bool,
    },
    Healthy,
    /// Waiting out the backoff before a restart.
    Backoff,
    /// The worker was asked to exit; waiting for it to go.
    Stopping,
    Degraded,
}

enum Event {
    Command(Option<Command>),
    Exited,
    StartProbe(bool),
    Timer,
    SteadyTick,
    SteadyProbe(bool),
    IdleTick,
    /// The last request in flight ended.
    Drained,
}

/// Start the task for `shared` and return where to send it commands. The
/// task ends when the sender is dropped, with the worker.
pub(crate) fn spawn(shared: Arc<Shared>) -> mpsc::UnboundedSender<Command> {
    let (commands, receiver) = mpsc::unbounded_channel();
    let actor = Actor {
        shared,
        commands: receiver,
        phase: Phase::Idle,
        launch: None,
        waiters: Vec::new(),
        stop_waiters: Vec::new(),
        unload_waiters: Vec::new(),
        stop_reason: StateReason::Stop,
        hung: false,
        start_error: None,
        deadline: None,
        attempt: 0,
        start_probe_wait: Duration::ZERO,
        healthy_since: None,
        steady_failures: 0,
        port_retries: 0,
        start_probe: None,
        steady_probe: None,
        timer: None,
        steady_sleep: None,
        idle_sleep: None,
    };
    tokio::spawn(actor.run());
    commands
}

struct Actor {
    shared: Arc<Shared>,
    commands: mpsc::UnboundedReceiver<Command>,
    phase: Phase,
    launch: Option<Launch>,
    /// Callers waiting for the current start, or for the next one.
    waiters: Vec<Waiter>,
    stop_waiters: Vec<oneshot::Sender<()>>,
    /// Callers of an unload that waits for the requests in flight.
    unload_waiters: Vec<oneshot::Sender<()>>,
    /// Why the stop under way was asked.
    stop_reason: StateReason,
    /// The current launch was killed because it stopped answering.
    hung: bool,
    /// Why a first start that was killed failed, reported once it exits.
    start_error: Option<WorkerError>,
    deadline: Option<Instant>,
    attempt: u32,
    /// The wait before the next start probe of the current launch.
    start_probe_wait: Duration,
    /// When the current launch became healthy.
    healthy_since: Option<Instant>,
    /// Steady probe failures of the current launch.
    steady_failures: u32,
    /// Launches of the current start retried because their port was taken.
    port_retries: u32,
    start_probe: Option<Probe>,
    steady_probe: Option<Probe>,
    /// The restart backoff, or the stop grace.
    timer: Option<Sleep>,
    steady_sleep: Option<Sleep>,
    idle_sleep: Option<Sleep>,
}

impl Actor {
    async fn run(mut self) {
        loop {
            let event = tokio::select! {
                biased;
                command = self.commands.recv() => Event::Command(command),
                // While a start probe runs, an exit is looked at only once the
                // probe has failed: a probe that succeeds comes first.
                () = exited(&mut self.launch), if self.start_probe.is_none() => Event::Exited,
                ok = poll_slot(&mut self.start_probe) => Event::StartProbe(ok),
                () = poll_slot(&mut self.timer) => Event::Timer,
                ok = poll_slot(&mut self.steady_probe) => Event::SteadyProbe(ok),
                () = poll_slot(&mut self.steady_sleep) => Event::SteadyTick,
                () = poll_slot(&mut self.idle_sleep) => Event::IdleTick,
                () = self.shared.drained.notified(), if !self.unload_waiters.is_empty() => {
                    Event::Drained
                }
            };
            match event {
                Event::Command(Some(command)) => self.command(command).await,
                Event::Command(None) => return self.shut_down().await,
                Event::Exited => self.on_exit(),
                Event::StartProbe(ok) => self.on_start_probe(ok),
                Event::Timer => self.on_timer().await,
                Event::SteadyTick => self.on_steady_tick(),
                Event::SteadyProbe(ok) => self.on_steady_probe(ok),
                Event::IdleTick => self.on_idle_tick(),
                // Looked at below.
                Event::Drained => {}
            }
            self.try_unload();
            // Starts asked during a stop, or left over by an ended start.
            if self.phase == Phase::Idle {
                self.waiters.retain(|w| !w.is_closed());
                if !self.waiters.is_empty() {
                    self.begin_start().await;
                    // An unload asked while that start was checked.
                    self.try_unload();
                }
            }
        }
    }

    async fn command(&mut self, command: Command) {
        match command {
            Command::Start(waiter) => match self.phase {
                Phase::Healthy => {
                    let endpoint = self.launch.as_ref().map(|l| l.endpoint.clone());
                    let _ = waiter.send(endpoint.ok_or(WorkerError::Stopped));
                }
                Phase::Degraded => {
                    let _ = waiter.send(Err(WorkerError::Degraded));
                }
                Phase::Idle => {
                    self.waiters.push(waiter);
                    self.begin_start().await;
                }
                // Joins the start under way, or the one after the stop.
                Phase::Starting { .. } | Phase::Backoff | Phase::Stopping => {
                    self.waiters.push(waiter)
                }
            },
            Command::Stop(waiter) => self.stop(Some(waiter), StateReason::Stop),
            Command::Abandoned => self.abandoned(),
            Command::Unload(waiter) => self.unload_waiters.push(waiter),
        }
    }

    /// Handle the commands asked while the actor waited on the gate, as
    /// long as the phase stays `phase`. A stop ends the drain; whatever was
    /// asked after it is left to the main loop. Returns whether the phase is
    /// still `phase`.
    pub(super) fn drain_while(&mut self, phase: Phase) -> bool {
        while self.phase == phase {
            match self.commands.try_recv() {
                Ok(Command::Start(waiter)) => self.waiters.push(waiter),
                Ok(Command::Stop(waiter)) => self.stop(Some(waiter), StateReason::Stop),
                Ok(Command::Abandoned) => self.abandoned(),
                Ok(Command::Unload(waiter)) => self.unload_waiters.push(waiter),
                Err(_) => break,
            }
        }
        self.phase == phase
    }

    fn abandoned(&mut self) {
        self.waiters.retain(|w| !w.is_closed());
        let first_start = self.phase == Phase::Starting { restart: false };
        if first_start && self.waiters.is_empty() {
            push_log(&self.shared, "start abandoned by every caller".to_string());
            self.stop(None, StateReason::Stop);
        }
    }

    /// A first start, for the callers in `waiters`.
    async fn begin_start(&mut self) {
        self.phase = Phase::Starting { restart: false };
        self.port_retries = 0;
        let admitted = match self.shared.spec.validate() {
            Ok(()) => admit(&self.shared).await,
            Err(err) => Err(err),
        };
        // What was asked while the gate was consulted comes first, in order:
        // a start joins this one; a stop ends it before anything launches,
        // and whatever was asked after the stop is left to the main loop, so
        // a start asked then gets a launch and a gate check of its own.
        let starting = Phase::Starting { restart: false };
        if !self.drain_while(starting) {
            return;
        }
        self.waiters.retain(|w| !w.is_closed());
        let reservation = match admitted {
            Ok(reservation) => reservation,
            Err(err) => return self.fail_start(err),
        };
        if self.waiters.is_empty() {
            return self.go_idle(StateReason::Stop);
        }
        self.publish(ServiceState::Starting, StateReason::LazyStart);
        match launch(&self.shared, reservation) {
            Ok(launch) => {
                self.attempt = 0;
                self.started(launch, false);
            }
            Err(err) => self.fail_start(err),
        }
    }

    fn started(&mut self, launch: Launch, restart: bool) {
        let endpoint = launch.endpoint.clone();
        self.shared.view_tx.send_replace(View {
            pid: Some(launch.pid),
            endpoint: Some(endpoint.clone()),
        });
        self.launch = Some(launch);
        self.phase = Phase::Starting { restart };
        self.deadline = Some(self.shared.clock.now() + self.shared.spec.start_timeout);
        self.steady_failures = 0;
        self.hung = false;
        self.start_probe_wait = self.shared.spec.first_probe_interval;
        self.start_probe = Some(probe_after(&self.shared, endpoint, None));
    }

    fn on_start_probe(&mut self, healthy: bool) {
        let Some(launch) = self.launch.as_mut() else {
            return;
        };
        // An answer only counts while this launch's process is alive: if it
        // exited, whatever answered on its port is not the worker, and it
        // must not be handed the endpoint and its secret. A failed answer
        // from an exited worker is its exit. If the exit cannot be told
        // (`None`), the worker is taken to be alive.
        if matches!(launch.child_exited(), Some(true)) {
            return self.on_exit();
        }
        // Before the worker has said it listens, an answer on its port may
        // come from another process: probe again.
        let healthy = healthy && launch.ready.load(Ordering::SeqCst);
        if healthy {
            // The model is loaded: its memory is in use now, and the gate
            // sees it as such.
            launch.reservation = None;
            let endpoint = launch.endpoint.clone();
            self.phase = Phase::Healthy;
            let now = self.shared.clock.now();
            self.healthy_since = Some(now);
            {
                let mut recorded = self.shared.recorded.lock().expect("recorded lock");
                let since = recorded.launched_at.unwrap_or(now);
                recorded.last_load = Some(now.saturating_duration_since(since));
            }
            self.publish(ServiceState::Healthy, StateReason::Ready);
            touch(&self.shared);
            if self.steady_sleep.is_none() {
                self.arm_steady();
            }
            if self.idle_sleep.is_none() {
                self.arm_idle();
            }
            for waiter in self.waiters.drain(..) {
                let _ = waiter.send(Ok(endpoint.clone()));
            }
            return;
        }
        let timed_out = self
            .deadline
            .is_some_and(|deadline| self.shared.clock.now() >= deadline);
        if timed_out {
            // Not reaped yet, so the group id is still ours. The exit that
            // follows ends the start: a failed first start, or a crash.
            process::kill_group_now(launch.pid);
            self.start_error = Some(WorkerError::StartTimeout(self.shared.spec.start_timeout));
        } else {
            // Probe again soon, then less often: 100 ms doubling to the
            // start interval, so a model that loads fast is ready fast.
            let ceiling = self.shared.spec.probe_interval;
            let wait = self.start_probe_wait.min(ceiling);
            let next = wait.saturating_mul(2).max(Duration::from_millis(1));
            self.start_probe_wait = next.min(ceiling);
            let endpoint = launch.endpoint.clone();
            self.start_probe = Some(probe_after(&self.shared, endpoint, Some(wait)));
        }
    }

    /// The worker process exited: reap it and decide what the exit was.
    fn on_exit(&mut self) {
        let Some(mut launch) = self.launch.take() else {
            return;
        };
        // How the process ended, for the log and the metrics: reaped by
        // now, so this only reads the status already collected.
        let status = launch.child.try_wait().ok().flatten();
        process::reap_group(&mut launch.guardian, launch.pid);
        if status.is_some() {
            self.shared
                .recorded
                .lock()
                .expect("recorded lock")
                .last_exit = status;
        }
        let _ =
            self.shared
                .pgid
                .compare_exchange(launch.pid, 0, Ordering::SeqCst, Ordering::SeqCst);
        self.shared.view_tx.send_modify(|view| view.pid = None);
        self.start_probe = None;
        self.leave_healthy();
        if self.retry_on_taken_port(&mut launch) {
            return;
        }
        // Gone: its memory is given back before anyone is answered, so a
        // caller that sees the stop or the failure also sees the memory free.
        drop(launch);
        match self.phase {
            Phase::Stopping => self.stopped(),
            Phase::Starting { restart: false } => {
                let err = self.start_error.take().unwrap_or(WorkerError::StartFailed);
                self.fail_start(err);
            }
            Phase::Healthy | Phase::Starting { restart: true } => self.crashed(status),
            Phase::Idle | Phase::Backoff | Phase::Degraded => {}
        }
    }

    /// A deliberate stop, asked by a caller (`waiter`) or by the actor.
    fn stop(&mut self, waiter: Option<oneshot::Sender<()>>, reason: StateReason) {
        self.stop_waiters.extend(waiter);
        if self.phase == Phase::Stopping {
            return; // joins the stop under way
        }
        self.stop_reason = reason;
        self.fail_waiters(&WorkerError::Stopped);
        self.start_probe = None;
        self.start_error = None;
        self.timer = None;
        self.leave_healthy();
        let Some(launch) = &self.launch else {
            return self.stopped();
        };
        self.phase = Phase::Stopping;
        self.publish(ServiceState::Stopping, reason);
        process::stop_group(launch.pid);
        self.timer = Some(self.shared.clock.sleep(self.shared.spec.stop_grace));
    }

    /// The stop is complete: answer it. A start asked meanwhile runs once
    /// this event is handled.
    fn stopped(&mut self) {
        self.go_idle(self.stop_reason);
        for waiter in self.stop_waiters.drain(..) {
            let _ = waiter.send(());
        }
    }

    /// The supervisor was dropped: end the worker with it.
    async fn shut_down(mut self) {
        if let Some(mut launch) = self.launch.take() {
            process::kill_group_now(launch.pid);
            let _ = launch.child.wait().await;
            process::reap_group(&mut launch.guardian, launch.pid);
        }
    }

    /// The state is published before the callers are answered, so a caller
    /// that sees the error also sees the state and its reason.
    fn fail_start(&mut self, err: WorkerError) {
        let reason = match err {
            WorkerError::RamDenied(_) => StateReason::Gate,
            WorkerError::Stopped => StateReason::Stop,
            _ => StateReason::StartFailed,
        };
        self.go_idle(reason);
        self.fail_waiters(&err);
    }

    fn degrade(&mut self, err: WorkerError, reason: StateReason) {
        self.clear_schedule();
        self.phase = Phase::Degraded;
        self.publish(ServiceState::Degraded, reason);
        self.fail_waiters(&err);
    }

    fn go_idle(&mut self, reason: StateReason) {
        self.clear_schedule();
        self.phase = Phase::Idle;
        self.publish(ServiceState::Stopped, reason);
    }

    fn clear_schedule(&mut self) {
        self.start_probe = None;
        self.steady_probe = None;
        self.timer = None;
        self.steady_sleep = None;
        self.idle_sleep = None;
        self.deadline = None;
        self.start_error = None;
    }

    fn fail_waiters(&mut self, err: &WorkerError) {
        for waiter in self.waiters.drain(..) {
            let _ = waiter.send(Err(err.duplicate()));
        }
    }

    /// A steady probe in flight belongs to the healthy phase; its schedule
    /// carries on.
    fn leave_healthy(&mut self) {
        if self.steady_probe.take().is_some() {
            self.arm_steady();
        }
    }

    /// Publish a state and its reason. Publishing the same pair again, as
    /// an idle unload does on its way to the stop, wakes nobody.
    fn publish(&self, state: ServiceState, reason: StateReason) {
        let change = StateChange { state, reason };
        if *self.shared.change_tx.borrow() == change {
            return;
        }
        self.shared.change_tx.send_replace(change);
        self.shared.state_tx.send_replace(state);
    }
}

/// A health probe of `endpoint`, after `delay` if one is given.
fn probe_after(shared: &Arc<Shared>, endpoint: Endpoint, delay: Option<Duration>) -> Probe {
    let shared = Arc::clone(shared);
    Box::pin(async move {
        if let Some(delay) = delay {
            shared.clock.sleep(delay).await;
        }
        probe(&shared, &endpoint).await
    })
}

/// Completes when the current launch's process exits; never without one.
async fn exited(launch: &mut Option<Launch>) {
    match launch {
        Some(launch) => {
            let _ = launch.child.wait().await;
        }
        None => std::future::pending().await,
    }
}

/// Runs the future in `slot` and empties the slot when it completes; never
/// completes while the slot is empty.
async fn poll_slot<T>(slot: &mut Option<Pin<Box<dyn Future<Output = T> + Send>>>) -> T {
    let Some(future) = slot.as_mut() else {
        return std::future::pending().await;
    };
    let output = future.await;
    *slot = None;
    output
}
