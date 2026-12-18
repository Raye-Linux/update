use std::collections::BTreeMap;

use raye_update_core::apt_parse::{
    classify_apt_error, parse_failed_sources, parse_fwupd_json, parse_print_uris_total_bytes,
    parse_simulation,
};
use raye_update_core::error::{ErrorCode, Result, UpdateError};
use raye_update_core::flatpak::{parse_flatpak_updates, FlatpakUpdate};
use raye_update_core::policy::{is_offline_source, partition_store_apps};
use raye_update_core::preflight::PreflightReport;
use raye_update_core::state::{
    CancellationToken, Phase, StateError, UpdateState, WaitReason,
};
use raye_update_sys::traits::{CommandSpec, SystemBoundary};
use serde::{Deserialize, Serialize};

use crate::events::EngineEvent;
use crate::store::{
    base_apt_opts, load_state, load_store_owned_names, save_run_state, wait_for_package_locks,
    write_pins_file, DEFAULT_LOCK_BASE_BACKOFF_MS, DEFAULT_LOCK_RETRIES, STORE_PINS_PATH,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckOptions {
    /// Report Flatpak updates in `flatpakPending` (true by default for visibility).
    pub include_flatpak: bool,
    /// Query `fwupdmgr get-updates --json` (true by default).
    pub include_firmware: bool,
    /// Whether check was explicitly requested by a user (bypasses game/metered deferral).
    pub user_requested: bool,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            include_flatpak: true,
            include_firmware: true,
            user_requested: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckResult {
    pub state: UpdateState,
    pub flatpak_pending: Vec<FlatpakUpdate>,
    pub preflight: PreflightReport,
}

/// Runs a full update check:
/// - Host preflight (disk space, battery, metered, game mode, dpkg lock)
/// - `apt-get update` with partial vs. total `brokenSources` classification
/// - `apt-get -s upgrade --with-new-pkgs` with `storeApps` separation and offline-source marking
/// - Optional `flatpak remote-ls --updates` (on by default) and `fwupdmgr get-updates`
pub fn run_check<F>(
    sys: &dyn SystemBoundary,
    opts: CheckOptions,
    cancel: &CancellationToken,
    mut on_event: F,
) -> Result<CheckResult>
where
    F: FnMut(EngineEvent),
{
    if cancel.is_cancelled() {
        return Err(UpdateError::Cancelled);
    }

    let preflight = sys.probe_preflight()?;
    for w in &preflight.warnings {
        on_event(EngineEvent::Warning {
            code: w.code.clone(),
            message: w.message.clone(),
        });
    }

    let mut state = load_state(sys);
    let now = sys.now_unix();

    // Respect active pause window on automated checks.
    if !opts.user_requested && state.paused_until > now {
        state.phase = Phase::Paused;
        save_run_state(sys, &mut state)?;
        return Ok(CheckResult {
            state,
            flatpak_pending: Vec::new(),
            preflight,
        });
    }

    let wait = preflight.wait_reason(opts.user_requested);
    if wait == WaitReason::Busy {
        let acquired = wait_for_package_locks(
            sys,
            DEFAULT_LOCK_RETRIES,
            DEFAULT_LOCK_BASE_BACKOFF_MS,
            cancel,
            &mut on_event,
        )?;
        if !acquired {
            state.phase = Phase::Waiting;
            state.wait_reason = WaitReason::Busy;
            save_run_state(sys, &mut state)?;
            on_event(EngineEvent::Phase {
                phase: Phase::Waiting,
                percent: 0,
                message: "Check deferred (busy)".to_owned(),
            });
            return Ok(CheckResult {
                state,
                flatpak_pending: Vec::new(),
                preflight,
            });
        }
    } else if !opts.user_requested && wait != WaitReason::None {
        state.phase = Phase::Waiting;
        state.wait_reason = wait;
        save_run_state(sys, &mut state)?;
        on_event(EngineEvent::Phase {
            phase: Phase::Waiting,
            percent: 0,
            message: format!("Check deferred ({})", wait.as_str()),
        });
        return Ok(CheckResult {
            state,
            flatpak_pending: Vec::new(),
            preflight,
        });
    }

    state.phase = Phase::Checking;
    state.wait_reason = WaitReason::None;
    state.check_percent = 10;
    state.error = None;
    save_run_state(sys, &mut state)?;

    on_event(EngineEvent::Phase {
        phase: Phase::Checking,
        percent: 10,
        message: "Refreshing APT package lists".to_owned(),
    });

    let configured_uris = fetch_configured_sources(sys);

    let mut update_args = base_apt_opts();
    update_args.push("update".to_owned());
    let update_out =
        sys.run_command_status(&CommandSpec::new("apt-get", update_args).with_apt_env())?;
    let update_combined = update_out.combined();
    let broken_sources = parse_failed_sources(&update_combined, &configured_uris);

    // If EVERY configured repository failed, treat as an error and do NOT stamp lastCheck!
    let all_failed = !configured_uris.is_empty() && broken_sources.len() >= configured_uris.len();
    if all_failed || (!update_out.success() && broken_sources.is_empty()) {
        let code = if all_failed {
            let inferred = classify_apt_error(&update_combined);
            if inferred == ErrorCode::Unknown {
                ErrorCode::NoInternet
            } else {
                inferred
            }
        } else {
            classify_apt_error(&update_combined)
        };
        state.phase = Phase::Error;
        state.check_percent = 0;
        state.broken_sources = broken_sources;
        state.error = Some(StateError {
            code,
            detail: tail_detail(&update_combined, 400),
        });
        save_run_state(sys, &mut state)?;
        return Err(UpdateError::Operation {
            code,
            detail: tail_detail(&update_combined, 400),
        });
    }

    if cancel.is_cancelled() {
        return Err(UpdateError::Cancelled);
    }

    on_event(EngineEvent::Phase {
        phase: Phase::Checking,
        percent: 45,
        message: "Computing system and Store package sets".to_owned(),
    });

    // Hold Store-managed apps from previous state + extras.json during APT simulation.
    let store_owned = load_store_owned_names(sys);
    let held_pins: Vec<(String, String)> = state
        .store_apps
        .iter()
        .filter(|a| !a.from.is_empty())
        .map(|a| (a.name.clone(), a.from.clone()))
        .collect();
    let store_pref_opt = write_pins_file(sys, STORE_PINS_PATH, &held_pins)?;

    let mut sim_args = vec!["-s".to_owned()];
    sim_args.extend(base_apt_opts());
    if let Some(ref opt) = store_pref_opt {
        sim_args.push("-o".to_owned());
        sim_args.push(opt.clone());
    }
    sim_args.extend(["upgrade".to_owned(), "--with-new-pkgs".to_owned()]);
    let sim_out = sys.run_command_status(&CommandSpec::new("apt-get", sim_args).with_apt_env())?;
    if !sim_out.success() {
        let combined = sim_out.combined();
        let code = classify_apt_error(&combined);
        state.phase = Phase::Error;
        state.check_percent = 0;
        state.error = Some(StateError {
            code,
            detail: tail_detail(&combined, 400),
        });
        save_run_state(sys, &mut state)?;
        return Err(UpdateError::Operation {
            code,
            detail: tail_detail(&combined, 400),
        });
    }

    let raw_pending = parse_simulation(&sim_out.stdout);
    let (mut system_pending, store_apps) = partition_store_apps(raw_pending, &store_owned);

    // Enrich restart flag using source package membership (`OFFLINE_SOURCES`).
    let source_map = resolve_source_packages(sys, &system_pending);
    for pkg in &mut system_pending {
        if !pkg.restart {
            if let Some(src) = source_map.get(&pkg.name) {
                if is_offline_source(src) {
                    pkg.restart = true;
                }
            }
        }
    }

    // Compute exact download bytes via `--print-uris`.
    let mut uris_args = vec!["--print-uris".to_owned(), "-qq".to_owned()];
    uris_args.extend(base_apt_opts());
    if let Some(ref opt) = store_pref_opt {
        uris_args.push("-o".to_owned());
        uris_args.push(opt.clone());
    }
    uris_args.extend(["upgrade".to_owned(), "--with-new-pkgs".to_owned()]);
    let total_bytes = sys
        .run_command_status(&CommandSpec::new("apt-get", uris_args).with_apt_env())
        .ok()
        .filter(|o| o.success())
        .map_or(0, |o| parse_print_uris_total_bytes(&o.stdout));

    if total_bytes > 0 {
        preflight.ensure_disk_space(total_bytes)?;
    }

    on_event(EngineEvent::Phase {
        phase: Phase::Checking,
        percent: 75,
        message: "Checking Flatpak and firmware updates".to_owned(),
    });

    let flatpak_pending = if opts.include_flatpak {
        query_flatpak_updates(sys)
    } else {
        Vec::new()
    };

    let firmware = if opts.include_firmware {
        query_firmware_updates(sys)
    } else {
        Vec::new()
    };

    let needs_restart = !firmware.is_empty() || system_pending.iter().any(|p| p.restart);
    state.pending = system_pending;
    state.store_apps = store_apps;
    state.firmware = firmware;
    state.broken_sources = broken_sources;
    state.total_bytes = total_bytes;
    state.downloaded_bytes = 0;
    state.needs_restart = needs_restart;
    state.last_check = now;
    state.check_percent = 0;
    state.error = None;
    state.phase = if state.pending.is_empty() && state.firmware.is_empty() {
        state.ready_id = String::new();
        Phase::Idle
    } else {
        state.ready_id = UpdateState::compute_ready_id(&state.pending, &state.firmware);
        Phase::Ready
    };

    save_run_state(sys, &mut state)?;

    on_event(EngineEvent::Phase {
        phase: state.phase,
        percent: 100,
        message: format!(
            "Check complete: {} system, {} store, {} flatpak, {} firmware",
            state.pending.len(),
            state.store_apps.len(),
            flatpak_pending.len(),
            state.firmware.len()
        ),
    });

    Ok(CheckResult {
        state,
        flatpak_pending,
        preflight,
    })
}

fn fetch_configured_sources(sys: &dyn SystemBoundary) -> Vec<String> {
    let spec = CommandSpec::new(
        "apt-get",
        vec![
            "indextargets".to_owned(),
            "--format".to_owned(),
            "$(REPO_URI)".to_owned(),
        ],
    );
    let Ok(out) = sys.run_command_status(&spec) else {
        return Vec::new();
    };
    if !out.success() {
        return Vec::new();
    }
    let mut uris: Vec<String> = out
        .stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    uris.sort();
    uris.dedup();
    uris
}

fn resolve_source_packages(
    sys: &dyn SystemBoundary,
    pending: &[raye_update_core::state::PendingPackage],
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if pending.is_empty() {
        return map;
    }
    let mut args = vec!["show".to_owned()];
    for p in pending {
        args.push(p.name.clone());
    }
    let Ok(out) = sys.run_command_status(&CommandSpec::new("apt-cache", args)) else {
        return map;
    };
    if !out.success() {
        return map;
    }

    let mut current_pkg: Option<String> = None;
    for line in out.stdout.lines() {
        if line.trim().is_empty() {
            current_pkg = None;
            continue;
        }
        if let Some(pkg) = line.strip_prefix("Package: ") {
            current_pkg = Some(pkg.trim().to_owned());
        } else if let Some(src) = line.strip_prefix("Source: ") {
            if let Some(ref pkg) = current_pkg {
                let src_name = src.split_whitespace().next().unwrap_or(src.trim());
                map.entry(pkg.clone()).or_insert_with(|| src_name.to_owned());
            }
        }
    }
    map
}

fn query_flatpak_updates(sys: &dyn SystemBoundary) -> Vec<FlatpakUpdate> {
    let spec = CommandSpec::new(
        "flatpak",
        vec![
            "remote-ls".to_owned(),
            "--updates".to_owned(),
            "--columns=application,name,branch,version,origin,size".to_owned(),
        ],
    );
    match sys.run_command_status(&spec) {
        Ok(out) if out.success() => parse_flatpak_updates(&out.stdout),
        _ => Vec::new(),
    }
}

fn query_firmware_updates(sys: &dyn SystemBoundary) -> Vec<raye_update_core::state::FirmwareUpdate> {
    let spec = CommandSpec::new(
        "fwupdmgr",
        vec!["get-updates".to_owned(), "--json".to_owned()],
    );
    match sys.run_command_status(&spec) {
        Ok(out) if out.success() => parse_fwupd_json(&out.stdout),
        _ => Vec::new(),
    }
}

fn tail_detail(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.len() <= max_chars {
        trimmed.to_owned()
    } else {
        let start = trimmed.len().saturating_sub(max_chars);
        let safe_start = trimmed
            .char_indices()
            .find(|(idx, _)| *idx >= start)
            .map_or(0, |(idx, _)| idx);
        trimmed.get(safe_start..).unwrap_or(trimmed).to_owned()
    }
}
