// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The actor's upkeep of a worker it started: crash restarts with backoff
//! and the breaker, the steady health probe, and idle unload.

use std::sync::atomic::{fence, Ordering};
use std::time::Duration;

use super::{probe_after, Actor, Phase, BREAKER_WINDOW, MAX_PORT_RETRIES};
use isonomic_inference_core::Reservation;

use crate::launch::{admit, launch, Launch};
use crate::metrics::StateReason;
use crate::process;
use crate::spec::WorkerError;
use crate::state::{should_trip_breaker, ServiceState};
use crate::supervisor::push_log;

impl Actor {
    pub(super) fn crashed(&mut self, status: Option<std::process::ExitStatus>) {
        // A restart the supervisor ended at its start deadline failed to
        // start; it did not crash.
        let timed_out = matches!(self.start_error.take(), Some(WorkerError::StartTimeout(_)));
        push_log(
            &self.shared,
            match status {
                // `exit status: 1`, or `signal: 9 (SIGKILL)`.
                Some(status) => format!("{} exited unexpectedly ({status})", self.shared.spec.name),
                None => format!("{} exited unexpectedly", self.shared.spec.name),
            },
        );
        let tripped = {
            let mut restarts = self.shared.restarts.lock().expect("restarts lock");
            let now = self.shared.clock.now();
            restarts.push_back(now);
            while let Some(front) = restarts.front() {
                if now.duration_since(*front) > BREAKER_WINDOW {
                    restarts.pop_front();
                } else {
                    break;
                }
            }
            should_trip_breaker(restarts.len() as u32)
        };
        if tripped {
            push_log(
                &self.shared,
                "circuit breaker tripped: >5 restarts in 10 min, entering degraded".to_string(),
            );
            return self.degrade(WorkerError::Degraded, StateReason::Breaker);
        }
        // A worker that stayed healthy for the breaker window has recovered:
        // its next restart waits the shortest backoff again. The breaker's
        // own count is left alone.
        let now = self.shared.clock.now();
        let stable = self.phase == Phase::Healthy
            && self
                .healthy_since
                .is_some_and(|since| now.saturating_duration_since(since) >= BREAKER_WINDOW);
        if stable {
            self.attempt = 0;
        }
        let reason = if std::mem::take(&mut self.hung) {
            StateReason::Hung
        } else if timed_out {
            StateReason::StartFailed
        } else {
            StateReason::Crash
        };
        self.phase = Phase::Backoff;
        self.publish(ServiceState::Starting, reason);
        let backoff = (self.shared.spec.backoff)(self.attempt);
        self.attempt = self.attempt.saturating_add(1);
        self.timer = Some(self.shared.clock.sleep(backoff));
    }

    pub(super) async fn on_timer(&mut self) {
        match self.phase {
            Phase::Backoff => self.restart().await,
            Phase::Stopping => {
                // The grace is over: kill what is left. Not reaped yet, so
                // the group id is still ours.
                if let Some(launch) = &self.launch {
                    process::kill_group_now(launch.pid);
                }
            }
            _ => {}
        }
    }

    /// The backoff is over: ask the gate again, then launch.
    pub(super) async fn restart(&mut self) {
        // A refusal stops here: the worker is not restarted, the state goes
        // back to Stopped, and the next request's lazy start asks again.
        let admitted = admit(&self.shared).await;
        // A stop asked during the gate check cancels the restart.
        if !self.drain_while(Phase::Backoff) {
            return;
        }
        let reservation = match admitted {
            Ok(reservation) => reservation,
            Err(reason) => {
                push_log(&self.shared, format!("restart refused: {reason}"));
                return self.fail_start(reason);
            }
        };
        self.shared.restart_total.fetch_add(1, Ordering::SeqCst);
        self.port_retries = 0;
        match launch(&self.shared, reservation) {
            Ok(launch) => self.started(launch, true),
            Err(err) => {
                push_log(&self.shared, format!("respawn failed: {err}"));
                self.degrade(err, StateReason::StartFailed);
            }
        }
    }

    /// A launch that exited while starting because another process holds
    /// its port is launched again on a new port, at most
    /// [`MAX_PORT_RETRIES`] times per start, without counting a crash. The
    /// port is chosen by the supervisor and released before the worker
    /// binds it, so another process can take it in between. Whether that
    /// happened is told by [`process::port_taken`] once the worker is gone.
    pub(super) fn retry_on_taken_port(&mut self, ended: &mut Launch) -> bool {
        let Phase::Starting { restart } = self.phase else {
            return false;
        };
        // A timed-out start was ended by the supervisor, not by the port.
        if self.start_error.is_some() || self.shared.spec.port.is_some() {
            return false;
        }
        // A socket has a fresh name at every launch: no one else holds it.
        let Some(addr) = ended.endpoint.addr.tcp() else {
            return false;
        };
        let port = addr.port();
        if !process::port_taken(addr) {
            return false;
        }
        if self.port_retries >= MAX_PORT_RETRIES {
            push_log(
                &self.shared,
                format!("port {port} was taken by another process again: giving up"),
            );
            return false;
        }
        self.port_retries += 1;
        push_log(
            &self.shared,
            format!("port {port} was taken by another process: launching on a new port"),
        );
        // The memory admitted for the start stays held for the new launch.
        let reservation = ended.reservation.take().unwrap_or_else(Reservation::none);
        match launch(&self.shared, reservation) {
            Ok(next) => self.started(next, restart),
            Err(err) => {
                push_log(&self.shared, format!("relaunch failed: {err}"));
                if restart {
                    self.degrade(err, StateReason::StartFailed);
                } else {
                    self.fail_start(err);
                }
            }
        }
        true
    }

    pub(super) fn on_steady_tick(&mut self) {
        match self.phase {
            Phase::Healthy => {
                if let Some(launch) = &self.launch {
                    let probe = probe_after(&self.shared, launch.endpoint.clone(), None);
                    self.steady_probe = Some(probe);
                }
            }
            // A restart is under way: keep the schedule.
            Phase::Starting { restart: true } | Phase::Backoff => self.arm_steady(),
            _ => {}
        }
    }

    pub(super) fn on_steady_probe(&mut self, ok: bool) {
        self.arm_steady();
        if ok {
            self.steady_failures = 0;
            return;
        }
        self.steady_failures += 1;
        if self.steady_failures >= 2 {
            push_log(
                &self.shared,
                "health probe failed twice while process alive: killing for restart".to_string(),
            );
            // Through the child handle: it signals only a process that has
            // not been reaped, so the pid is still this worker's.
            if let Some(launch) = self.launch.as_mut() {
                let _ = launch.child.start_kill();
                self.hung = true;
            }
            self.steady_failures = 0;
        }
    }

    pub(super) fn on_idle_tick(&mut self) {
        let Some(idle) = self.shared.spec.idle_unload else {
            return;
        };
        match self.phase {
            Phase::Healthy => {}
            Phase::Starting { restart: true } | Phase::Backoff => return self.arm_idle(),
            _ => return,
        }
        let now = self.shared.clock.now();
        let last_used = *self.shared.last_used.lock().expect("last_used lock");
        let idle_for = now.saturating_duration_since(last_used);
        let kept = self
            .shared
            .keep_until
            .lock()
            .expect("keep_until lock")
            .is_some_and(|until| now < until);
        if idle_for < idle || kept || self.shared.active.load(Ordering::SeqCst) > 0 {
            return self.arm_idle();
        }
        // Say the worker is going before looking at requests a last time: a
        // request that starts now either is seen here or sees the stop and
        // waits for the next start.
        self.publish(ServiceState::Stopping, StateReason::Idle);
        fence(Ordering::SeqCst);
        if self.shared.active.load(Ordering::SeqCst) > 0 {
            // A request began at that moment: keep the worker. Subscribers
            // see a brief Stopping, and a request that saw it is answered
            // by the healthy worker.
            self.publish(ServiceState::Healthy, StateReason::Ready);
            return self.arm_idle();
        }
        push_log(
            &self.shared,
            format!("idle for {idle:?}: unloading {}", self.shared.spec.name),
        );
        self.stop(None, StateReason::Idle);
    }

    /// An unload asked for: stop the worker once no request is in flight.
    pub(super) fn try_unload(&mut self) {
        if self.unload_waiters.is_empty() {
            return;
        }
        match self.phase {
            Phase::Idle | Phase::Degraded => {
                for waiter in self.unload_waiters.drain(..) {
                    let _ = waiter.send(());
                }
                return;
            }
            // Answered with the stop under way.
            Phase::Stopping => return self.stop_waiters.append(&mut self.unload_waiters),
            Phase::Starting { .. } | Phase::Backoff | Phase::Healthy => {}
        }
        if self.shared.active.load(Ordering::SeqCst) > 0 {
            return; // until the last request ends
        }
        if self.phase == Phase::Healthy {
            // As for idle unload: a request that starts now either is seen
            // here or sees the stop and waits for the next start.
            self.publish(ServiceState::Stopping, StateReason::Unload);
            fence(Ordering::SeqCst);
            if self.shared.active.load(Ordering::SeqCst) > 0 {
                self.publish(ServiceState::Healthy, StateReason::Ready);
                return;
            }
        }
        push_log(
            &self.shared,
            format!("unloading {} on request", self.shared.spec.name),
        );
        self.stop_waiters.append(&mut self.unload_waiters);
        self.stop(None, StateReason::Unload);
    }

    pub(super) fn arm_steady(&mut self) {
        let interval = self.shared.spec.steady_probe_interval;
        self.steady_sleep = Some(self.shared.clock.sleep(interval));
    }

    pub(super) fn arm_idle(&mut self) {
        if let Some(idle) = self.shared.spec.idle_unload {
            let check = (idle / 2).max(Duration::from_millis(25));
            self.idle_sleep = Some(self.shared.clock.sleep(check));
        }
    }
}
