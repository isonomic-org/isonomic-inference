// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Memory held for loads that were admitted but are not resident yet.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{RamDenial, RamGate};

/// Memory held for one admitted load; released when dropped.
pub struct Reservation {
    release: Option<Box<dyn FnOnce() + Send>>,
}

impl Reservation {
    /// A reservation that holds nothing, for gates that do not track loads.
    pub fn none() -> Self {
        Self { release: None }
    }

    /// A reservation that runs `release` once, when it is dropped.
    pub fn on_release(release: impl FnOnce() + Send + 'static) -> Self {
        Self {
            release: Some(Box::new(release)),
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

impl fmt::Debug for Reservation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reservation")
            .field("holds", &self.release.is_some())
            .finish()
    }
}

/// Wraps a gate so that loads admitted but not yet resident count against
/// later admissions. Share one between every supervisor that loads models
/// on the same machine (for example the chat and the embedding model):
/// two starts at the same time are then asked about together, not each
/// against the same free memory.
///
/// Each admission asks the wrapped gate about its own bytes plus every
/// reservation still held. Admissions are made one at a time.
///
/// The wrapped gate must read the machine's free memory as it is now: a
/// reservation is released once its model is resident, and from then on
/// only the wrapped gate accounts for it (a fixed budget such as
/// [`FixedGate`](super::FixedGate) would forget it). While a model loads,
/// the memory it already uses is counted twice, which errs on the side of
/// refusing. The wrapped gate is asked under the wrapper's lock: it must
/// answer quickly and must not call back into the wrapper.
pub struct ReservingGate {
    inner: Arc<dyn RamGate>,
    reserved: Arc<Mutex<u64>>,
}

impl ReservingGate {
    pub fn new(inner: Arc<dyn RamGate>) -> Self {
        Self {
            inner,
            reserved: Arc::new(Mutex::new(0)),
        }
    }

    /// Bytes held by reservations not yet released.
    pub fn reserved_bytes(&self) -> u64 {
        *lock(&self.reserved)
    }

    fn ask(&self, model_bytes: u64, held: u64) -> Result<(), RamDenial> {
        self.inner
            .admit(model_bytes.saturating_add(held))
            .map_err(|mut denial| {
                if held > 0 {
                    denial.reason = format!(
                        "{} ({held} bytes are held for models that are still starting)",
                        denial.reason
                    );
                }
                denial
            })
    }
}

impl RamGate for ReservingGate {
    fn admit(&self, model_bytes: u64) -> Result<(), RamDenial> {
        let held = self.reserved_bytes();
        self.ask(model_bytes, held)
    }

    fn reserve(&self, model_bytes: u64) -> Result<Reservation, RamDenial> {
        let mut reserved = lock(&self.reserved);
        self.ask(model_bytes, *reserved)?;
        *reserved = reserved.saturating_add(model_bytes);
        let shared = Arc::clone(&self.reserved);
        Ok(Reservation::on_release(move || {
            let mut reserved = lock(&shared);
            *reserved = reserved.saturating_sub(model_bytes);
        }))
    }
}

/// The count is one number, never left half-updated, so a panic elsewhere
/// while the lock was held leaves it usable: a release in `Drop` never
/// panics.
fn lock(reserved: &Mutex<u64>) -> MutexGuard<'_, u64> {
    reserved.lock().unwrap_or_else(PoisonError::into_inner)
}

impl fmt::Debug for ReservingGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReservingGate")
            .field("reserved_bytes", &self.reserved_bytes())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::super::FixedGate;
    use super::*;

    fn gate(available: u64) -> ReservingGate {
        ReservingGate::new(Arc::new(FixedGate::with_available(available)))
    }

    #[test]
    fn a_held_reservation_counts_against_the_next_admission() {
        let gate = gate(100);
        let first = gate.reserve(60).unwrap();
        assert_eq!(gate.reserved_bytes(), 60);
        let denial = gate.reserve(60).unwrap_err();
        assert_eq!(denial.required_bytes, 120);
        assert!(denial.reason.contains("60 bytes are held"), "{denial}");
        assert!(gate.admit(60).is_err());
        assert!(gate.reserve(40).is_ok(), "what fits beside it is admitted");
        drop(first);
        assert_eq!(gate.reserved_bytes(), 0);
        assert!(gate.reserve(60).is_ok());
    }

    #[test]
    fn a_refused_load_holds_nothing() {
        let gate = gate(100);
        assert!(gate.reserve(101).is_err());
        assert_eq!(gate.reserved_bytes(), 0);
    }

    #[test]
    fn a_gate_that_does_not_track_loads_holds_nothing() {
        let plain = FixedGate::with_available(100);
        let held = plain.reserve(100).unwrap();
        assert!(plain.reserve(100).is_ok());
        drop(held);
        assert!(plain.reserve(101).is_err());
    }

    #[test]
    fn a_gate_that_panicked_still_releases() {
        struct Panicking;
        impl RamGate for Panicking {
            fn admit(&self, model_bytes: u64) -> Result<(), RamDenial> {
                assert!(model_bytes < 50, "a gate that panics");
                Ok(())
            }
        }
        let gate = Arc::new(ReservingGate::new(Arc::new(Panicking)));
        let held = gate.reserve(10).unwrap();
        let panicked = std::thread::spawn({
            let gate = Arc::clone(&gate);
            move || gate.reserve(60).map(drop)
        })
        .join();
        assert!(panicked.is_err());
        drop(held);
        assert_eq!(gate.reserved_bytes(), 0);
    }

    #[test]
    fn concurrent_admissions_never_exceed_the_budget() {
        let gate = Arc::new(gate(100));
        let held: Vec<_> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    let gate = Arc::clone(&gate);
                    s.spawn(move || gate.reserve(30).ok())
                })
                .collect();
            handles
                .into_iter()
                .filter_map(|h| h.join().unwrap())
                .collect()
        });
        assert_eq!(held.len(), 3);
        assert_eq!(gate.reserved_bytes(), 90);
    }
}
