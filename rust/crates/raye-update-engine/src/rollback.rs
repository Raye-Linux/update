use raye_update_core::error::{ErrorCode, Result, UpdateError};
use raye_update_core::snapshot::SnapshotStage;
use raye_update_core::state::Phase;
use raye_update_sys::traits::SystemBoundary;
use serde::{Deserialize, Serialize};

use crate::events::EngineEvent;
use crate::store::{load_state, require_root_or_elevation};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RollbackOptions {
    /// Explicit Snapper snapshot ID; when `None`, uses the last recorded pre-update snapshot.
    pub snapshot_id: Option<String>,
    /// When `true`, validates and reports the rollback plan without mutating Btrfs/Snapper.
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackResult {
    pub provider: String,
    pub snapshot_id: String,
    pub dry_run: bool,
    pub prepared: bool,
    pub reboot_required: bool,
    pub message: String,
}

/// Resolves the last recorded pre-update Snapper snapshot ID and safely prepares
/// (or simulates in `--dry-run`) a Btrfs rollback.
pub fn run_rollback<F>(
    sys: &dyn SystemBoundary,
    opts: RollbackOptions,
    mut on_event: F,
) -> Result<RollbackResult>
where
    F: FnMut(EngineEvent),
{
    if !opts.dry_run {
        require_root_or_elevation(sys, "rollback")?;
        // The update permission needs no password, and going back does.
        if sys.started_by_pkexec() {
            return Err(UpdateError::ElevationDenied {
                detail: "'rollback' has to be started with sudo".to_owned(),
            });
        }
    }

    let snapshot_id = resolve_snapshot_id(sys, opts.snapshot_id)?;
    let provider = sys.snapshot_hook().provider_name().to_owned();

    on_event(EngineEvent::Phase {
        phase: Phase::Repairing,
        percent: 25,
        message: if opts.dry_run {
            format!("Simulating {provider} rollback to snapshot #{snapshot_id}")
        } else {
            format!("Preparing {provider} rollback to snapshot #{snapshot_id}")
        },
    });

    let message = sys
        .snapshot_hook()
        .prepare_rollback(&snapshot_id, opts.dry_run)?;

    on_event(EngineEvent::Snapshot {
        stage: SnapshotStage::Rollback,
        provider: provider.clone(),
        snapshot_id: Some(snapshot_id.clone()),
        ok: true,
    });

    on_event(EngineEvent::Phase {
        phase: Phase::Idle,
        percent: 100,
        message: message.clone(),
    });

    Ok(RollbackResult {
        provider,
        snapshot_id,
        dry_run: opts.dry_run,
        prepared: !opts.dry_run,
        reboot_required: !opts.dry_run,
        message,
    })
}

fn resolve_snapshot_id(sys: &dyn SystemBoundary, explicit: Option<String>) -> Result<String> {
    if let Some(id) = explicit.filter(|s| !s.trim().is_empty()) {
        return Ok(id.trim().to_owned());
    }
    if let Some(last_pre) = sys.snapshot_hook().read_last_pre_snapshot()? {
        return Ok(last_pre);
    }
    let state = load_state(sys);
    if let Some(pre_id) = state
        .last_install
        .and_then(|l| l.snapshot)
        .and_then(|s| s.pre_id)
        .filter(|s| !s.trim().is_empty())
    {
        return Ok(pre_id);
    }
    Err(UpdateError::Operation {
        code: ErrorCode::RollbackUnavailable,
        detail: "no recorded pre-update snapshot ID found (pass --snapshot-id to specify one)"
            .to_owned(),
    })
}
