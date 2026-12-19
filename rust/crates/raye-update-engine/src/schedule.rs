use serde::Serialize;

use raye_update_core::archive::{
    channel_from_insider_source, evaluate_archive, parse_deb822, parse_gpg_primary_fingerprints,
    render_insider_source, ArchiveCheckReport, ArchiveConfig, UpdateChannel, ARCHIVE_FINGERPRINTS,
};
use raye_update_core::error::{Result, UpdateError};
use raye_update_core::policy::{
    valid_active_hours, MAX_PAUSE_WEEKS, MAX_SCHEDULE_SECS, WEEK_SECS,
};
use raye_update_core::preflight::DpkgLockState;
use raye_update_core::state::{ActiveHours, ArmedAction, ArmedPlan, Phase, UpdateState};
use raye_update_sys::traits::{CommandSpec, SystemBoundary};

use crate::store::{
    load_state, require_root_or_elevation, save_state, OFFLINE_LINK_PATH, OFFLINE_TARGET_PATH,
    REBOOT_PKGS_PATH,
};

pub const ARCHIVE_SOURCE_PATH: &str = "/etc/apt/sources.list.d/raye.sources";
pub const ARCHIVE_MIRRORS_PATH: &str = "/etc/apt/mirrors/raye.list";
pub const INSIDER_SOURCE_PATH: &str = "/etc/apt/sources.list.d/raye-insider.sources";
pub const CHECK_ASKED_PATH: &str = "/run/raye-update/check-asked";
pub const CHECK_SERVICE_UNIT: &str = "raye-update.service";
pub const LIVE_INSTALL_NOW_UNIT: &str = "raye-update-live@now.service";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceTriggerResult {
    pub unit: String,
    pub triggered: bool,
}

/// Arms the downloaded update set for installation at next start-up (`/system-update`).
pub fn arm_offline(
    sys: &dyn SystemBoundary,
    then: ArmedAction,
    at: u64,
) -> Result<UpdateState> {
    arm_offline_with_options(sys, then, at, false)
}

/// Arms the downloaded update set with optional immediate reboot (`--now`).
///
/// Mirrors legacy `raye-update arm --then restart|shutdown [--at TIME] [--now]`:
/// - Returns `UpdateError::Validation` (exit `2`) when `--at` and `--now` are combined or out of range.
/// - Returns `UpdateError::NothingToArm` (exit `3`) when no updates are downloaded (`readyId` empty).
/// - Returns `UpdateError::AnotherToolArmed` (exit `4`) when another tool owns `/system-update`.
/// - When `right_now` is set, triggers `systemctl --no-block reboot` unless a live install is in progress
///   (in which case `armed.afterInstall = true` defers the reboot until the live install completes).
pub fn arm_offline_with_options(
    sys: &dyn SystemBoundary,
    then: ArmedAction,
    at: u64,
    right_now: bool,
) -> Result<UpdateState> {
    require_root_or_elevation(sys, "arm")?;
    if at > 0 && right_now {
        return Err(UpdateError::validation(
            "now",
            "--now cannot be combined with --at",
        ));
    }
    let now = sys.now_unix();
    if at > 0 && (at <= now || at.saturating_sub(now) > MAX_SCHEDULE_SECS) {
        return Err(UpdateError::validation(
            "at",
            "scheduled restart time must be in the future and within 7 days",
        ));
    }
    let mut state = load_state(sys);
    if state.ready_id.is_empty() {
        return Err(UpdateError::NothingToArm);
    }
    if let Some(existing) = sys.read_symlink(OFFLINE_LINK_PATH) {
        if existing != OFFLINE_TARGET_PATH {
            return Err(UpdateError::AnotherToolArmed { existing });
        }
    }
    let was_in_use = state.phase == Phase::Installing && state.armed.is_none();
    let after_install = right_now && was_in_use;

    sys.create_symlink(OFFLINE_TARGET_PATH, OFFLINE_LINK_PATH)?;
    state.armed = Some(ArmedPlan {
        then,
        at,
        after_install,
    });
    state.phase = Phase::Armed;
    save_state(sys, &mut state)?;

    if right_now && !after_install {
        // Offline install runs at start-up; reboot enters system-update.target,
        // and then the offline unit applies `then` (restart or shutdown).
        let _ = sys.run_command_status(&CommandSpec::new(
            "systemctl",
            vec!["--no-block".to_owned(), "reboot".to_owned()],
        ))?;
    }

    Ok(state)
}

/// Triggers a non-blocking update check via `raye-update.service` and stamps
/// `/run/raye-update/check-asked` so the run is treated as user-requested.
pub fn trigger_check_now(sys: &dyn SystemBoundary) -> Result<ServiceTriggerResult> {
    require_root_or_elevation(sys, "check-now")?;
    let stamp = format!("{}\n", sys.now_unix());
    let _ = sys.write_file_atomic(CHECK_ASKED_PATH, stamp.as_bytes(), 0o644);

    let out = sys.run_command_status(&CommandSpec::new(
        "systemctl",
        vec![
            "start".to_owned(),
            "--no-block".to_owned(),
            CHECK_SERVICE_UNIT.to_owned(),
        ],
    ))?;
    if !out.success() {
        return Err(UpdateError::CommandFailed {
            program: "systemctl".to_owned(),
            exit_code: out.exit_code,
            stderr: out.stderr,
        });
    }
    Ok(ServiceTriggerResult {
        unit: CHECK_SERVICE_UNIT.to_owned(),
        triggered: true,
    })
}

/// Triggers a non-blocking live install via `raye-update-live@now.service`.
pub fn trigger_install_now(sys: &dyn SystemBoundary) -> Result<ServiceTriggerResult> {
    require_root_or_elevation(sys, "install-now")?;
    let out = sys.run_command_status(&CommandSpec::new(
        "systemctl",
        vec![
            "start".to_owned(),
            "--no-block".to_owned(),
            LIVE_INSTALL_NOW_UNIT.to_owned(),
        ],
    ))?;
    if !out.success() {
        return Err(UpdateError::CommandFailed {
            program: "systemctl".to_owned(),
            exit_code: out.exit_code,
            stderr: out.stderr,
        });
    }
    Ok(ServiceTriggerResult {
        unit: LIVE_INSTALL_NOW_UNIT.to_owned(),
        triggered: true,
    })
}

/// Disarms a pending offline start-up update.
pub fn disarm_offline(sys: &dyn SystemBoundary) -> Result<UpdateState> {
    require_root_or_elevation(sys, "disarm")?;
    if sys.read_symlink(OFFLINE_LINK_PATH).as_deref() == Some(OFFLINE_TARGET_PATH) {
        sys.remove_file_if_exists(OFFLINE_LINK_PATH)?;
    }
    let mut state = load_state(sys);
    state.armed = None;
    if state.phase == Phase::Armed {
        state.phase = if state.ready_id.is_empty() {
            Phase::Idle
        } else {
            Phase::Ready
        };
    }
    save_state(sys, &mut state)?;
    Ok(state)
}

/// Pauses automatic updates for `1..=5` weeks.
pub fn pause_updates(sys: &dyn SystemBoundary, weeks: u64) -> Result<UpdateState> {
    if !(1..=MAX_PAUSE_WEEKS).contains(&weeks) {
        return Err(UpdateError::validation(
            "weeks",
            format!("pause duration must be between 1 and {MAX_PAUSE_WEEKS} weeks"),
        ));
    }
    let mut state = load_state(sys);
    let now = sys.now_unix();
    state.paused_until = now.saturating_add(weeks.saturating_mul(WEEK_SECS));
    state.phase = Phase::Paused;
    save_state(sys, &mut state)?;
    Ok(state)
}

/// Resumes paused updates.
pub fn resume_updates(sys: &dyn SystemBoundary) -> Result<UpdateState> {
    let mut state = load_state(sys);
    state.paused_until = 0;
    if state.phase == Phase::Paused {
        state.phase = if state.ready_id.is_empty() {
            Phase::Idle
        } else {
            Phase::Ready
        };
    }
    save_state(sys, &mut state)?;
    Ok(state)
}

/// Configures local active hours (`0..=23`, span <= 18h).
pub fn set_active_hours(sys: &dyn SystemBoundary, start: u8, end: u8) -> Result<UpdateState> {
    if !valid_active_hours(start, end) {
        return Err(UpdateError::validation(
            "activeHours",
            "hours must be 0..=23 with a non-empty span of at most 18 hours",
        ));
    }
    let mut state = load_state(sys);
    state.active_hours = ActiveHours { start, end };
    save_state(sys, &mut state)?;
    Ok(state)
}

pub fn set_auto_restart(sys: &dyn SystemBoundary, enabled: bool) -> Result<UpdateState> {
    let mut state = load_state(sys);
    state.auto_restart = enabled;
    save_state(sys, &mut state)?;
    Ok(state)
}

#[must_use]
pub fn current_channel(sys: &dyn SystemBoundary) -> UpdateChannel {
    match sys.read_to_string_bounded(INSIDER_SOURCE_PATH, 64 * 1024) {
        Ok(raw) => channel_from_insider_source(&raw),
        Err(_) => UpdateChannel::Stable,
    }
}

pub fn set_channel(sys: &dyn SystemBoundary, channel: UpdateChannel) -> Result<UpdateChannel> {
    require_root_or_elevation(sys, "channel set")?;
    let before = current_channel(sys);
    if channel == UpdateChannel::Stable {
        sys.remove_file_if_exists(INSIDER_SOURCE_PATH)?;
        return Ok(before);
    }
    let cfg = read_archive_config(sys, ARCHIVE_SOURCE_PATH, ARCHIVE_MIRRORS_PATH);
    let keyring = cfg.keyring.as_deref().unwrap_or("");
    let text = render_insider_source(channel, &cfg.uris, keyring)?;
    sys.write_file_atomic(INSIDER_SOURCE_PATH, text.as_bytes(), 0o644)?;
    Ok(before)
}

/// Inspects Raye APT archive configuration and GPG keyring fingerprints (`archive-check`).
#[must_use]
pub fn run_archive_check(
    sys: &dyn SystemBoundary,
    source_path: Option<&str>,
    mirrors_path: Option<&str>,
    pinned_override: Option<&[&str]>,
    release_mode: bool,
) -> ArchiveCheckReport {
    let cfg = read_archive_config(
        sys,
        source_path.unwrap_or(ARCHIVE_SOURCE_PATH),
        mirrors_path.unwrap_or(ARCHIVE_MIRRORS_PATH),
    );
    evaluate_archive(
        cfg,
        pinned_override.unwrap_or(ARCHIVE_FINGERPRINTS),
        release_mode,
    )
}

fn read_archive_config(
    sys: &dyn SystemBoundary,
    source_path: &str,
    mirrors_path: &str,
) -> ArchiveConfig {
    let Ok(text) = sys.read_to_string_bounded(source_path, 256 * 1024) else {
        return ArchiveConfig {
            source: source_path.to_owned(),
            exists: false,
            uris: Vec::new(),
            addresses: Vec::new(),
            keyring: None,
            keyring_exists: false,
            keyring_fingerprints: None,
        };
    };

    let fields = parse_deb822(&text);
    let uris: Vec<String> = fields
        .get("uris")
        .map(|s| s.split_whitespace().map(ToOwned::to_owned).collect())
        .unwrap_or_default();

    let mut addresses = Vec::new();
    for uri in &uris {
        if let Some(mirror_file) = uri.strip_prefix("mirror+file:") {
            let path = if mirror_file.is_empty() {
                mirrors_path
            } else {
                mirror_file
            };
            if let Ok(mtxt) = sys.read_to_string_bounded(path, 256 * 1024) {
                for line in mtxt.lines() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() && !trimmed.starts_with('#') {
                        if let Some(addr) = trimmed.split_whitespace().next() {
                            addresses.push(addr.to_owned());
                        }
                    }
                }
            }
        } else {
            addresses.push(uri.clone());
        }
    }

    let keyring = fields
        .get("signed-by")
        .filter(|s| !s.is_empty())
        .cloned();
    let keyring_exists = keyring.as_deref().is_some_and(|k| sys.path_exists(k));
    let keyring_fingerprints = if let (Some(ref key_path), true) = (&keyring, keyring_exists) {
        let gpg_spec = CommandSpec::new(
            "gpg",
            vec![
                "--with-colons".to_owned(),
                "--show-keys".to_owned(),
                key_path.clone(),
            ],
        );
        sys.run_command_status(&gpg_spec)
            .ok()
            .filter(|o| o.success())
            .map(|o| parse_gpg_primary_fingerprints(&o.stdout))
    } else {
        None
    };

    ArchiveConfig {
        source: source_path.to_owned(),
        exists: true,
        uris,
        addresses,
        keyring,
        keyring_exists,
        keyring_fingerprints,
    }
}

/// Generates a privacy-safe diagnostic report matching `raye-update diagnostic`.
#[must_use]
pub fn generate_diagnostic(sys: &dyn SystemBoundary) -> String {
    let state = load_state(sys);
    let channel = current_channel(sys);
    let dpkg_lock = if sys.is_root() {
        match sys.check_dpkg_lock() {
            DpkgLockState::Busy => "yes",
            DpkgLockState::Free => "no",
        }
    } else {
        "unknown (not root)"
    };
    let reboot_due = sys
        .read_to_string_bounded(REBOOT_PKGS_PATH, 64 * 1024)
        .unwrap_or_default();
    let reboot_list: Vec<&str> = reboot_due
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(20)
        .collect();

    let mut lines = vec![
        "Raye Update diagnostic (Rust v3)".to_owned(),
        format!("Channel: {}", channel.as_str()),
        format!("Phase: {:?} (waitReason: {:?})", state.phase, state.wait_reason),
        format!("Checked everything: {}", state.checked_everything),
        format!(
            "Pending: {} system, {} store apps, {} firmware (restart needed: {})",
            state.pending.len(),
            state.store_apps.len(),
            state.firmware.len(),
            state.needs_restart
        ),
        format!("dpkg busy: {dpkg_lock}"),
        format!(
            "Restart due for: {}",
            if reboot_list.is_empty() {
                "nothing".to_owned()
            } else {
                reboot_list.join(", ")
            }
        ),
    ];
    if let Some(ref err) = state.error {
        lines.push(format!("Error: {} ({})", err.code.as_str(), err.detail));
    }
    if !state.broken_sources.is_empty() {
        lines.push(format!("Broken sources: {}", state.broken_sources.len()));
    }
    lines.join("\n") + "\n"
}
