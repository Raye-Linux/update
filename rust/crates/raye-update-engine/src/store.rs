use std::collections::BTreeSet;

use raye_update_core::error::{Result, UpdateError};
use raye_update_core::policy::base_package_name;
use raye_update_core::state::{CancellationToken, PendingPackage, UpdateState};
use raye_update_sys::traits::SystemBoundary;
use serde_json::Value;

use crate::events::EngineEvent;

pub const DEFAULT_LOCK_RETRIES: u32 = 5;
pub const DEFAULT_LOCK_BASE_BACKOFF_MS: u64 = 500;
pub const MAX_LOCK_BACKOFF_MS: u64 = 5_000;

/// Enforces root privileges for mutating operations, returning structured Polkit-aware
/// errors (`elevation_denied` or `elevation_unavailable`) when invoked unprivileged.
pub fn require_root_or_elevation(sys: &dyn SystemBoundary, action: &str) -> Result<()> {
    if sys.is_root() {
        return Ok(());
    }
    if sys.pkexec_available() {
        Err(UpdateError::ElevationDenied {
            detail: format!(
                "'{action}' requires administrator privileges via Polkit (pkexec /usr/libexec/raye-update-rs; action org.raye.update.rs)"
            ),
        })
    } else {
        Err(UpdateError::ElevationUnavailable {
            detail: format!(
                "'{action}' requires root privileges, and /usr/bin/pkexec is not installed"
            ),
        })
    }
}

/// Waits for concurrent APT/dpkg locks (`/var/lib/dpkg/lock-frontend`, `/var/lib/dpkg/lock`,
/// `/var/lib/apt/lists/lock`) with bounded exponential backoff, emitting `waiting_for_lock`
/// events. Returns `Ok(true)` once locks are free, or `Ok(false)` if still held on timeout.
pub fn wait_for_package_locks<F>(
    sys: &dyn SystemBoundary,
    max_attempts: u32,
    base_backoff_ms: u64,
    cancel: &CancellationToken,
    mut on_event: F,
) -> Result<bool>
where
    F: FnMut(EngineEvent),
{
    let Some(mut lock_path) = sys.held_lock_path() else {
        return Ok(true);
    };

    for attempt in 1..=max_attempts {
        if cancel.is_cancelled() {
            return Err(UpdateError::Cancelled);
        }
        let shift = attempt.saturating_sub(1).min(6);
        let wait_ms = base_backoff_ms
            .saturating_mul(1u64 << shift)
            .min(MAX_LOCK_BACKOFF_MS);
        on_event(EngineEvent::WaitingForLock {
            attempt,
            max_attempts,
            wait_ms,
            lock_path: lock_path.clone(),
            message: format!(
                "Waiting for package lock '{lock_path}' (attempt {attempt}/{max_attempts}, retry in {wait_ms} ms)"
            ),
        });
        sys.sleep_ms(wait_ms);
        if cancel.is_cancelled() {
            return Err(UpdateError::Cancelled);
        }
        match sys.held_lock_path() {
            None => return Ok(true),
            Some(next_path) => lock_path = next_path,
        }
    }

    Ok(false)
}

pub const STATE_PATH: &str = "/var/lib/raye-update/state.json";
pub const STORE_EXTRAS_PATH: &str = "/usr/share/raye-store/extras.json";
pub const APT_PREFERENCES_PATH: &str = "/etc/apt/preferences";
pub const STORE_PINS_PATH: &str = "/run/raye-update/store-apps";
pub const LIVE_PINS_PATH: &str = "/run/raye-update/live-pins";
pub const DIAGNOSTIC_PATH: &str = "/var/lib/raye-update/diagnostic.txt";
pub const OFFLINE_LINK_PATH: &str = "/system-update";
pub const OFFLINE_TARGET_PATH: &str = "/var/lib/raye-update/offline";
pub const REBOOT_REQUIRED_PATH: &str = "/run/reboot-required";
pub const REBOOT_PKGS_PATH: &str = "/run/reboot-required.pkgs";
pub const FIRMWARE_CACHE_DIR: &str = "/var/cache/raye-update/firmware";
pub const RAYE_TPM_BIN: &str = "/usr/libexec/raye-tpm";

const MAX_STATE_BYTES: usize = 2 * 1024 * 1024;

/// Standard non-interactive APT CLI flags matching `src/raye_update.py`.
#[must_use]
pub fn base_apt_opts() -> Vec<String> {
    vec![
        "-q".to_owned(),
        "-o".to_owned(),
        "DPkg::Lock::Timeout=120".to_owned(),
        "-o".to_owned(),
        "Dpkg::Options::=--force-confdef".to_owned(),
        "-o".to_owned(),
        "Dpkg::Options::=--force-confold".to_owned(),
        "-o".to_owned(),
        "APT::Get::Never-Include-Phased-Updates=true".to_owned(),
    ]
}

#[must_use]
pub fn load_state(sys: &dyn SystemBoundary) -> UpdateState {
    match sys.read_to_string_bounded(STATE_PATH, MAX_STATE_BYTES) {
        Ok(raw) => UpdateState::from_json_lenient(&raw),
        Err(_) => UpdateState::default(),
    }
}

pub fn save_state(sys: &dyn SystemBoundary, state: &mut UpdateState) -> Result<()> {
    state.refresh_derived();
    let val = state
        .to_compat_json()
        .map_err(|e| UpdateError::parse("state.json serialize", e.to_string()))?;
    let mut rendered = serde_json::to_string_pretty(&val)
        .map_err(|e| UpdateError::parse("state.json format", e.to_string()))?;
    rendered.push('\n');
    sys.write_file_atomic(STATE_PATH, rendered.as_bytes(), 0o644)
}

/// Saves a background run's state while preserving owner-set fields (`armed`, `pausedUntil`,
/// `activeHours`, `autoRestart`) from disk so concurrent Settings edits are never clobbered.
pub fn save_run_state(sys: &dyn SystemBoundary, state: &mut UpdateState) -> Result<()> {
    let on_disk = load_state(sys);
    state.preserve_owner_keys_from(&on_disk);
    save_state(sys, state)
}

/// Loads Store-owned package names from `/usr/share/raye-store/extras.json`.
#[must_use]
pub fn load_store_owned_names(sys: &dyn SystemBoundary) -> BTreeSet<String> {
    let Ok(raw) = sys.read_to_string_bounded(STORE_EXTRAS_PATH, 1024 * 1024) else {
        return BTreeSet::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return BTreeSet::new();
    };
    let Some(apps) = val.get("apps").and_then(Value::as_array) else {
        return BTreeSet::new();
    };
    apps.iter()
        .filter_map(|a| a.get("package").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(|s| base_package_name(s).to_owned())
        .collect()
}

/// Writes per-run APT preferences holding Store-managed apps at their installed version
/// so Raye Update never touches apps owned by Raye Store.
pub fn write_pins_file(
    sys: &dyn SystemBoundary,
    path: &str,
    pinned_packages: &[(String, String)],
) -> Result<Option<String>> {
    if pinned_packages.is_empty() {
        return Ok(None);
    }
    let base = sys
        .read_to_string_bounded(APT_PREFERENCES_PATH, 512 * 1024)
        .unwrap_or_default();
    let mut text = if base.trim().is_empty() {
        String::new()
    } else {
        format!("{}\n\n", base.trim_end())
    };
    for (name, installed_ver) in pinned_packages {
        if installed_ver.is_empty() {
            continue;
        }
        text.push_str(&format!(
            "Package: {}\nPin: version {installed_ver}\nPin-Priority: 1001\n\n",
            base_package_name(name)
        ));
    }
    if text.trim().is_empty() {
        return Ok(None);
    }
    sys.write_file_atomic(path, text.as_bytes(), 0o644)?;
    Ok(Some(format!("Dir::Etc::Preferences={path}")))
}

/// Builds pin entries for all `restart: true` packages so `apt-get upgrade` computes
/// the exact safe live-installable subset.
#[must_use]
pub fn collect_offline_pins(pending: &[PendingPackage]) -> Vec<(String, String)> {
    pending
        .iter()
        .filter(|p| p.restart && !p.from.is_empty())
        .map(|p| (p.name.clone(), p.from.clone()))
        .collect()
}

/// Updates `/run/reboot-required` and `/run/reboot-required.pkgs` atomically.
pub fn mark_reboot_required(sys: &dyn SystemBoundary, packages: &[String]) -> Result<()> {
    if packages.is_empty() {
        return Ok(());
    }
    let existing = sys
        .read_to_string_bounded(REBOOT_PKGS_PATH, 256 * 1024)
        .unwrap_or_default();
    let mut merged: BTreeSet<String> = existing
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    for p in packages {
        merged.insert(base_package_name(p).to_owned());
    }
    let mut body = String::new();
    for name in &merged {
        body.push_str(name);
        body.push('\n');
    }
    sys.write_file_atomic(REBOOT_PKGS_PATH, body.as_bytes(), 0o644)?;
    sys.write_file_atomic(
        REBOOT_REQUIRED_PATH,
        b"*** System restart required ***\n",
        0o644,
    )?;
    Ok(())
}
