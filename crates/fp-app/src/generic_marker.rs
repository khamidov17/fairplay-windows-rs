//! The leave marker of a generic website exam, kept in the FairPlay data folder through `StateStore`.
//! It is written when the 60 s cover starts and removed when the leave ends; a marker found at start
//! means the app died while covering, and the next start finishes that leave (it never relocks).
//! The JSON shape is the C# one (`{"attemptId", "hosts", "startedAt"}`), so a build change in the middle
//! of a leave still reads it.

use crate::ports::StateStore;
use fp_session::leave::{LeaveMarkerStore, Marker};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// The marker file of a generic exam leave (the Connect exam page has its own, `exam-leave-marker.json`).
pub(crate) const MARKER_FILE: &str = "leave-marker.json";

#[derive(Serialize, Deserialize)]
struct MarkerFile {
    #[serde(rename = "attemptId")]
    attempt_id: String,
    hosts: Vec<String>,
    #[serde(rename = "startedAt")]
    started_at: f64,
}

/// A `LeaveMarkerStore` over the app's state folder.
#[derive(Clone)]
pub(crate) struct StateMarker(pub(crate) Arc<dyn StateStore>);

impl LeaveMarkerStore for StateMarker {
    fn save(&mut self, marker: &Marker) {
        let file = MarkerFile {
            attempt_id: marker.attempt_id.clone(),
            hosts: marker.hosts.clone(),
            started_at: marker.started_at,
        };
        if let Ok(json) = serde_json::to_vec(&file) {
            // Best effort, as in C#: a marker that cannot be written only loses the crash recovery.
            let _ = self.0.write(MARKER_FILE, &json);
        }
    }

    fn load(&self) -> Option<Marker> {
        let bytes = self.0.read(MARKER_FILE).ok().flatten()?;
        let file: MarkerFile = serde_json::from_slice(&bytes).ok()?;
        Some(Marker {
            attempt_id: file.attempt_id,
            hosts: file.hosts,
            started_at: file.started_at,
        })
    }

    fn clear(&mut self) {
        let _ = self.0.remove(MARKER_FILE);
    }
}
