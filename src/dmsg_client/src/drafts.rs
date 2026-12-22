//! The one answer every editor gets when it saves a draft on this device.
use serde::{Deserialize, Serialize};

/// What became of a draft save. Mail, vault and channel editors each keep one
/// encrypted record per draft with a revision its writer only moves forward.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftSave {
    /// This revision is on disk.
    Saved,
    /// A newer revision is already on disk. This one was not written.
    Stale,
    /// The draft was sent, saved or discarded. A late save does not revive it.
    Consumed,
}

impl DraftSave {
    /// Whether the submitted revision is on disk.
    #[must_use]
    pub fn saved(self) -> bool {
        self == Self::Saved
    }
}
