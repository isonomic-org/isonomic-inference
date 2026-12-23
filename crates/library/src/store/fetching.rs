// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What this process is fetching, so that calls count each other's files.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use isonomic_inference_core::timeout;

use crate::download::{ModelError, ModelSpec};
use crate::options::DownloadOptions;
use crate::source::WeightSource;

/// Every call that is fetching now.
pub(super) type Fetches = Arc<Mutex<Vec<Arc<Fetch>>>>;

/// The files one call wants.
#[derive(Debug)]
pub(super) struct Fetch {
    pub(super) specs: Vec<ModelSpec>,
    /// Whether room was made for them. Until then another call must not
    /// count on it. Read and written under the index's lock.
    has_room: AtomicBool,
}

impl Fetch {
    pub(super) fn wants(&self, sha256: &str) -> bool {
        self.specs
            .iter()
            .any(|s| s.sha256_hex.eq_ignore_ascii_case(sha256))
    }
}

/// One call's place in the list, until dropped.
pub(super) struct Fetching {
    all: Fetches,
    own: Arc<Fetch>,
}

impl Fetching {
    pub(super) fn start(all: &Fetches, specs: Vec<ModelSpec>) -> Self {
        let own = Arc::new(Fetch {
            specs,
            has_room: AtomicBool::new(false),
        });
        all.lock().expect("fetching lock").push(Arc::clone(&own));
        Self {
            all: Arc::clone(all),
            own,
        }
    }

    pub(super) fn specs(&self) -> &[ModelSpec] {
        &self.own.specs
    }

    pub(super) fn has_room(&self) {
        self.own.has_room.store(true, Ordering::SeqCst);
    }

    /// The other calls that room was made for.
    pub(super) fn others(&self) -> Vec<Arc<Fetch>> {
        let all = self.all.lock().expect("fetching lock");
        all.iter()
            .filter(|f| !Arc::ptr_eq(f, &self.own) && f.has_room.load(Ordering::SeqCst))
            .cloned()
            .collect()
    }
}

impl Drop for Fetching {
    fn drop(&mut self) {
        let mut all = self.all.lock().expect("fetching lock");
        all.retain(|f| !Arc::ptr_eq(f, &self.own));
    }
}

/// Check that some source has each of `specs`, by opening it and reading
/// nothing: no model is removed for one that cannot be had.
pub(super) async fn can_be_had(
    sources: &[&dyn WeightSource],
    specs: &[ModelSpec],
    options: &DownloadOptions,
) -> Result<(), ModelError> {
    for spec in specs {
        let name = &spec.file_name;
        let mut last = Some(ModelError::Source {
            name: name.clone(),
            reason: "no source was given".into(),
        });
        for source in sources {
            let limit = options.stall_limit;
            let open = source.open(spec, 0);
            // Zero is no limit, as for the download itself.
            let reply = if limit.is_zero() {
                Some(open.await)
            } else {
                timeout(&*options.clock, limit, open).await
            };
            match reply {
                Some(Ok(_)) => {
                    last = None;
                    break;
                }
                Some(Err(e)) => last = Some(e),
                None => {
                    last = Some(ModelError::Stalled {
                        name: name.clone(),
                        limit,
                    })
                }
            }
        }
        if let Some(error) = last {
            return Err(error);
        }
    }
    Ok(())
}
