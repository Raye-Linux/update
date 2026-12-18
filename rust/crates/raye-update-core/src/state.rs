use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::error::ErrorCode;
use crate::snapshot::SnapshotMetadata;

pub const STATE_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    Waiting,
    Downloading,
    Ready,
    Armed,
    Installing,
    Paused,
    Error,
    Repairing,
}

impl Phase {
    #[must_use]
    pub const fn as_v1_state(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Checking => "checking",
            Self::Waiting => "waiting",
            Self::Downloading => "downloading",
            Self::Ready | Self::Armed | Self::Installing => "ready",
            Self::Paused => "paused",
            Self::Error => "error",
            Self::Repairing => "repairing",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WaitReason {
    #[default]
    #[serde(rename = "")]
    None,
    Game,
    Metered,
    Battery,
    Busy,
}

impl WaitReason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Game => "game",
            Self::Metered => "metered",
            Self::Battery => "battery",
            Self::Busy => "busy",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageKind {
    Kernel,
    Driver,
    Security,
    App,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageApplyState {
    Queued,
    Installing,
    Installed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPackage {
    pub name: String,
    #[serde(default)]
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub origin: String,
    pub kind: PackageKind,
    #[serde(default = "default_true")]
    pub restart: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<PackageApplyState>,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreAppEntry {
    pub name: String,
    #[serde(default)]
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub origin: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FirmwareUpdate {
    pub device: String,
    pub device_id: String,
    #[serde(default)]
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub needs_power: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArmedAction {
    Restart,
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArmedPlan {
    pub then: ArmedAction,
    #[serde(default)]
    pub at: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub after_install: bool,
}

const fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveHours {
    pub start: u8,
    pub end: u8,
}

impl Default for ActiveHours {
    fn default() -> Self {
        Self { start: 8, end: 17 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastInstall {
    pub time: u64,
    pub count: usize,
    #[serde(default)]
    pub firmware: usize,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_set: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<SnapshotMetadata>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateError {
    pub code: ErrorCode,
    #[serde(default)]
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceProblem {
    Offline,
    Missing,
    Unsigned,
    Invalid,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokenSource {
    pub uri: String,
    pub problem: SourceProblem,
}

/// Complete `/var/lib/raye-update/state.json` schema v2 document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub phase: Phase,
    #[serde(default)]
    pub wait_reason: WaitReason,
    #[serde(default)]
    pub pending: Vec<PendingPackage>,
    #[serde(default)]
    pub count: usize,
    #[serde(default)]
    pub downloaded_bytes: u64,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub needs_restart: bool,
    #[serde(default)]
    pub ready_id: String,
    #[serde(default)]
    pub paused_until: u64,
    #[serde(default)]
    pub active_hours: ActiveHours,
    #[serde(default)]
    pub auto_restart: bool,
    #[serde(default)]
    pub armed: Option<ArmedPlan>,
    #[serde(default)]
    pub last_check: u64,
    #[serde(default)]
    pub last_install: Option<LastInstall>,
    #[serde(default)]
    pub kernel_change: bool,
    #[serde(default)]
    pub firmware: Vec<FirmwareUpdate>,
    #[serde(default)]
    pub error: Option<StateError>,
    #[serde(default)]
    pub install_attempts: u32,
    #[serde(default)]
    pub install_percent: u8,
    #[serde(default)]
    pub check_percent: u8,
    #[serde(default)]
    pub bytes_per_second: u64,
    #[serde(default)]
    pub seconds_left: u64,
    #[serde(default)]
    pub broken_sources: Vec<BrokenSource>,
    #[serde(default = "default_true")]
    pub checked_everything: bool,
    #[serde(default)]
    pub store_apps: Vec<StoreAppEntry>,
}

const fn default_version() -> u32 {
    STATE_SCHEMA_VERSION
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            version: STATE_SCHEMA_VERSION,
            phase: Phase::Idle,
            wait_reason: WaitReason::None,
            pending: Vec::new(),
            count: 0,
            downloaded_bytes: 0,
            total_bytes: 0,
            needs_restart: false,
            ready_id: String::new(),
            paused_until: 0,
            active_hours: ActiveHours::default(),
            auto_restart: false,
            armed: None,
            last_check: 0,
            last_install: None,
            kernel_change: false,
            firmware: Vec::new(),
            error: None,
            install_attempts: 0,
            install_percent: 0,
            check_percent: 0,
            bytes_per_second: 0,
            seconds_left: 0,
            broken_sources: Vec::new(),
            checked_everything: true,
            store_apps: Vec::new(),
        }
    }
}

impl UpdateState {
    /// Derives `checkedEverything` per `docs/state.md`: true only when
    /// `brokenSources` is empty and `phase` is not `Error`.
    #[must_use]
    pub fn compute_checked_everything(&self) -> bool {
        self.broken_sources.is_empty() && self.phase != Phase::Error
    }

    /// Recomputes derived fields (`count`, `kernel_change`, `checked_everything`).
    pub fn refresh_derived(&mut self) {
        self.version = STATE_SCHEMA_VERSION;
        self.count = self.pending.len();
        self.kernel_change = self
            .pending
            .iter()
            .any(|p| p.kind == PackageKind::Kernel);
        self.checked_everything = self.compute_checked_everything();
    }

    /// Preserves owner-controlled settings (`armed`, `pausedUntil`, `activeHours`, `autoRestart`)
    /// from an on-disk snapshot when saving a background run.
    pub fn preserve_owner_keys_from(&mut self, disk: &Self) {
        self.armed = disk.armed.clone();
        self.paused_until = disk.paused_until;
        self.active_hours = disk.active_hours;
        self.auto_restart = disk.auto_restart;
    }

    /// Computes a stable 12-hex-char `readyId` identifying the downloaded update set.
    #[must_use]
    pub fn compute_ready_id(pending: &[PendingPackage], firmware: &[FirmwareUpdate]) -> String {
        if pending.is_empty() && firmware.is_empty() {
            return String::new();
        }
        let mut hasher = Sha256::new();
        let mut pkgs: Vec<(&str, &str)> = pending
            .iter()
            .map(|p| (p.name.as_str(), p.to.as_str()))
            .collect();
        pkgs.sort_unstable();
        for (name, to) in pkgs {
            hasher.update(name.as_bytes());
            hasher.update(b"=");
            hasher.update(to.as_bytes());
            hasher.update(b"\n");
        }
        let mut fws: Vec<(&str, &str)> = firmware
            .iter()
            .map(|f| (f.device_id.as_str(), f.to.as_str()))
            .collect();
        fws.sort_unstable();
        for (id, to) in fws {
            hasher.update(b"fw:");
            hasher.update(id.as_bytes());
            hasher.update(b"=");
            hasher.update(to.as_bytes());
            hasher.update(b"\n");
        }
        let digest = hex::encode(hasher.finalize());
        digest.get(..12).unwrap_or(&digest).to_owned()
    }

    /// Serializes v2 state along with the legacy v1 compatibility keys documented in `docs/state.md`
    /// (`state`, `updates`, `packages`, `reason`, `checked`, `ready_id`, `paused_until`).
    pub fn to_compat_json(&self) -> serde_json::Result<Value> {
        let mut normalized = self.clone();
        normalized.refresh_derived();
        let mut val = serde_json::to_value(&normalized)?;
        if let Value::Object(ref mut map) = val {
            inject_v1_compat_keys(&normalized, map);
        }
        Ok(val)
    }

    /// Parses state JSON defensively: unreadable or malformed files fall back to default `idle`.
    #[must_use]
    pub fn from_json_lenient(raw: &str) -> Self {
        serde_json::from_str::<Self>(raw).unwrap_or_default()
    }
}

fn inject_v1_compat_keys(state: &UpdateState, map: &mut Map<String, Value>) {
    map.insert(
        "state".to_owned(),
        Value::String(state.phase.as_v1_state().to_owned()),
    );
    map.insert("updates".to_owned(), Value::from(state.count));
    let pkg_names: Vec<Value> = state
        .pending
        .iter()
        .map(|p| Value::String(p.name.clone()))
        .collect();
    map.insert("packages".to_owned(), Value::Array(pkg_names));
    let reason = if state.phase == Phase::Error {
        state
            .error
            .as_ref()
            .map(|e| e.detail.clone())
            .unwrap_or_default()
    } else if matches!(state.phase, Phase::Waiting | Phase::Ready) {
        state.wait_reason.as_str().to_owned()
    } else {
        String::new()
    };
    map.insert("reason".to_owned(), Value::String(reason));
    map.insert("checked".to_owned(), Value::from(state.last_check));
    map.insert(
        "ready_id".to_owned(),
        Value::String(state.ready_id.clone()),
    );
    map.insert("paused_until".to_owned(), Value::from(state.paused_until));
}

/// Lock-free cooperative cancellation token for long-running checks/applies.
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compat_json_emits_v2_and_v1_keys_and_derives_checked_everything(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let mut st = UpdateState {
            phase: Phase::Idle,
            last_check: 1_793_462_520,
            broken_sources: vec![BrokenSource {
                uri: "mirror+file:/etc/apt/mirrors/raye.list".to_owned(),
                problem: SourceProblem::Missing,
            }],
            ..UpdateState::default()
        };
        st.refresh_derived();
        assert!(!st.checked_everything);

        let val = st.to_compat_json()?;
        assert_eq!(val.get("version").and_then(Value::as_u64), Some(2));
        assert_eq!(
            val.get("checkedEverything").and_then(Value::as_bool),
            Some(false)
        );
        assert_eq!(val.get("state").and_then(Value::as_str), Some("idle"));
        assert_eq!(val.get("updates").and_then(Value::as_u64), Some(0));
        assert_eq!(
            val.get("checked").and_then(Value::as_u64),
            Some(1_793_462_520)
        );
        Ok(())
    }

    #[test]
    fn ready_id_is_order_independent_and_empty_when_nothing_pending() {
        assert_eq!(UpdateState::compute_ready_id(&[], &[]), "");
        let a = PendingPackage {
            name: "curl".to_owned(),
            from: "8.0".to_owned(),
            to: "8.1".to_owned(),
            origin: "Ubuntu".to_owned(),
            kind: PackageKind::Security,
            restart: false,
            state: None,
        };
        let b = PendingPackage {
            name: "bash".to_owned(),
            from: "5.2".to_owned(),
            to: "5.3".to_owned(),
            origin: "Ubuntu".to_owned(),
            kind: PackageKind::System,
            restart: false,
            state: None,
        };
        let id1 = UpdateState::compute_ready_id(&[a.clone(), b.clone()], &[]);
        let id2 = UpdateState::compute_ready_id(&[b, a], &[]);
        assert_eq!(id1.len(), 12);
        assert_eq!(id1, id2);
    }

    #[test]
    fn lenient_loader_recovers_idle_on_corrupted_state_file() {
        let st = UpdateState::from_json_lenient("{corrupted");
        assert_eq!(st.phase, Phase::Idle);
        assert_eq!(st.version, STATE_SCHEMA_VERSION);
    }
}
