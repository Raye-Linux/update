use raye_update_core::snapshot::SnapshotStage;
use raye_update_core::state::{PackageApplyState, Phase};
use serde::{Deserialize, Serialize};

/// Structured progress/telemetry events streamed to CLI and NDJSON IPC consumers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum EngineEvent {
    Phase {
        phase: Phase,
        percent: u8,
        message: String,
    },
    Package {
        source: String,
        name: String,
        state: PackageApplyState,
        percent: u8,
    },
    Snapshot {
        stage: SnapshotStage,
        provider: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        snapshot_id: Option<String>,
        ok: bool,
    },
    #[serde(rename = "waiting_for_lock")]
    WaitingForLock {
        attempt: u32,
        max_attempts: u32,
        wait_ms: u64,
        lock_path: String,
        message: String,
    },
    Warning {
        code: String,
        message: String,
    },
}
