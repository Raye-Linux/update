use raye_update_core::apt_parse::{
    classify_apt_error, is_lock_error, parse_status_fd_line, AptStatusKind,
};
use raye_update_core::error::{ErrorCode, Result, UpdateError};
use raye_update_core::policy::{is_boot_chain_package, needs_real_restart_after_offline};
use raye_update_core::preflight::DpkgLockState;
use raye_update_core::snapshot::{SnapshotMetadata, SnapshotStage};
use raye_update_core::state::{
    CancellationToken, LastInstall, PackageApplyState, Phase, StateError, UpdateState, WaitReason,
};
use raye_update_sys::traits::{CommandSpec, SystemBoundary};
use serde::{Deserialize, Serialize};

use crate::events::EngineEvent;
use crate::repair::run_repair;
use crate::store::{
    base_apt_opts, collect_offline_pins, load_state, mark_reboot_required,
    require_root_or_elevation, save_run_state, wait_for_package_locks, write_pins_file,
    DEFAULT_LOCK_BASE_BACKOFF_MS, DEFAULT_LOCK_RETRIES, FIRMWARE_CACHE_DIR, LIVE_PINS_PATH,
    OFFLINE_LINK_PATH, RAYE_TPM_BIN,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApplyMode {
    /// Install only live-safe (`restart: false`) packages using APT pins.
    #[default]
    Live,
    /// Boot-time offline install (`--no-download --fix-missing`) + verified firmware.
    Offline,
    /// Full upgrade (live + offline packages).
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplyOptions {
    pub mode: ApplyMode,
    /// Flatpak apply is strictly opt-in (`false` by default) so `raye-store` remains
    /// the primary owner of app updates unless explicitly requested.
    pub include_flatpak: bool,
    pub user_requested: bool,
}

impl Default for ApplyOptions {
    fn default() -> Self {
        Self {
            mode: ApplyMode::Live,
            include_flatpak: false,
            user_requested: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyResult {
    pub state: UpdateState,
    pub applied_apt: usize,
    pub applied_flatpak: usize,
    pub applied_firmware: usize,
    pub reboot_required: bool,
    pub snapshot: Option<SnapshotMetadata>,
}

/// Applies updates transactionally with preflight gating, self-heal, pre/post Snapper hooks,
/// live `APT::Status-Fd` streaming, optional opt-in Flatpak updates, and TPM-guarded firmware.
pub fn run_apply<F>(
    sys: &dyn SystemBoundary,
    opts: ApplyOptions,
    cancel: &CancellationToken,
    mut on_event: F,
) -> Result<ApplyResult>
where
    F: FnMut(EngineEvent),
{
    if cancel.is_cancelled() {
        return Err(UpdateError::Cancelled);
    }
    require_root_or_elevation(sys, "apply")?;

    let preflight = sys.probe_preflight()?;
    for w in &preflight.warnings {
        on_event(EngineEvent::Warning {
            code: w.code.clone(),
            message: w.message.clone(),
        });
    }

    if preflight.dpkg_lock == DpkgLockState::Busy {
        let acquired = wait_for_package_locks(
            sys,
            DEFAULT_LOCK_RETRIES,
            DEFAULT_LOCK_BASE_BACKOFF_MS,
            cancel,
            &mut on_event,
        )?;
        if !acquired {
            return Err(UpdateError::LockBusy {
                detail: "package manager lock remained held after bounded backoff".to_owned(),
            });
        }
    }

    let preflight = sys.probe_preflight()?;
    let wait = preflight.wait_reason(opts.user_requested);
    if wait != WaitReason::None && opts.mode != ApplyMode::Offline {
        let mut state = load_state(sys);
        state.wait_reason = wait;
        if state.phase == Phase::Idle {
            state.phase = Phase::Waiting;
        }
        save_run_state(sys, &mut state)?;
        return Err(UpdateError::Preflight {
            code: ErrorCode::Busy,
            detail: format!("apply deferred due to {}", wait.as_str()),
        });
    }

    // Heal any interrupted dpkg state before applying new updates.
    let repair_res = run_repair(sys, &mut on_event)?;
    if repair_res.busy {
        return Err(UpdateError::LockBusy {
            detail: "dpkg became busy during pre-apply repair".to_owned(),
        });
    }

    let mut state = load_state(sys);
    preflight.ensure_disk_space(state.total_bytes)?;

    let now = sys.now_unix();
    let targets: Vec<String> = match opts.mode {
        ApplyMode::Live => state
            .pending
            .iter()
            .filter(|p| !p.restart)
            .map(|p| p.name.clone())
            .collect(),
        ApplyMode::Offline | ApplyMode::All => {
            state.pending.iter().map(|p| p.name.clone()).collect()
        }
    };

    if targets.is_empty() && state.firmware.is_empty() && !opts.include_flatpak {
        return Ok(ApplyResult {
            state,
            applied_apt: 0,
            applied_flatpak: 0,
            applied_firmware: 0,
            reboot_required: false,
            snapshot: None,
        });
    }

    // Create Btrfs/Snapper pre-update restore point hook.
    let snap_desc = format!("Raye Update ({:?})", opts.mode);
    let pre_id = sys.snapshot_hook().create_pre(&snap_desc)?;
    on_event(EngineEvent::Snapshot {
        stage: SnapshotStage::Pre,
        provider: sys.snapshot_hook().provider_name().to_owned(),
        snapshot_id: pre_id.clone(),
        ok: true,
    });

    state.phase = Phase::Installing;
    state.wait_reason = WaitReason::None;
    state.install_percent = 0;
    for p in &mut state.pending {
        if targets.contains(&p.name) {
            p.state = Some(PackageApplyState::Queued);
        }
    }
    save_run_state(sys, &mut state)?;

    on_event(EngineEvent::Phase {
        phase: Phase::Installing,
        percent: 5,
        message: format!("Installing {} APT packages", targets.len()),
    });

    let mut applied_apt: usize = 0;
    let mut reboot_pkgs: Vec<String> = Vec::new();

    if !targets.is_empty() {
        let live_pref = if opts.mode == ApplyMode::Live {
            let offline_pins = collect_offline_pins(&state.pending);
            write_pins_file(sys, LIVE_PINS_PATH, &offline_pins)?
        } else {
            None
        };

        let mut args = vec!["-c2".to_owned(), "-n7".to_owned(), "apt-get".to_owned()];
        args.extend(base_apt_opts());
        args.push("-o".to_owned());
        args.push("APT::Status-Fd=1".to_owned());
        if let Some(ref opt) = live_pref {
            args.push("-o".to_owned());
            args.push(opt.clone());
        }
        args.push("-y".to_owned());
        if opts.mode == ApplyMode::Offline {
            args.push("--no-download".to_owned());
            args.push("--fix-missing".to_owned());
        }
        args.extend(["upgrade".to_owned(), "--with-new-pkgs".to_owned()]);

        let mut cmd = CommandSpec::new("ionice", args).with_apt_env();
        if pre_id.is_some() {
            cmd = cmd.with_env("DISABLE_APT_SNAPSHOT", "yes");
        }

        let out = sys.run_command_streaming(&cmd, &mut |line| {
            if let Some(ev) = parse_status_fd_line(line) {
                if matches!(ev.kind, AptStatusKind::PmStatus | AptStatusKind::PmError) {
                    let pkg_state = if ev.kind == AptStatusKind::PmError {
                        PackageApplyState::Failed
                    } else if ev.message.starts_with("Installed ") {
                        PackageApplyState::Installed
                    } else {
                        PackageApplyState::Installing
                    };
                    on_event(EngineEvent::Package {
                        source: "apt".to_owned(),
                        name: ev.item,
                        state: pkg_state,
                        percent: ev.percent,
                    });
                }
            }
        })?;

        if !out.success() {
            let combined = out.combined();
            let post_id = close_snapshot(sys, pre_id.as_deref(), &snap_desc, &mut on_event)?;
            if is_lock_error(&combined) {
                clear_package_states(&mut state);
                state.phase = Phase::Ready;
                state.install_percent = 0;
                save_run_state(sys, &mut state)?;
                return Err(UpdateError::LockBusy {
                    detail: "dpkg lock contended during apt-get upgrade".to_owned(),
                });
            }
            let code = if opts.mode == ApplyMode::Live {
                ErrorCode::InstallFailed
            } else {
                classify_apt_error(&combined)
            };
            clear_package_states(&mut state);
            state.phase = Phase::Error;
            state.error = Some(StateError {
                code,
                detail: combined.clone(),
            });
            state.last_install = Some(LastInstall {
                time: now,
                count: 0,
                firmware: 0,
                ok: false,
                restart_set: if opts.mode == ApplyMode::Live && !state.ready_id.is_empty() {
                    Some(state.ready_id.clone())
                } else {
                    None
                },
                packages: Vec::new(),
                snapshot: make_snapshot_meta(sys, pre_id, post_id, snap_desc, now),
            });
            save_run_state(sys, &mut state)?;
            return Err(UpdateError::Operation {
                code,
                detail: combined,
            });
        }

        applied_apt = targets.len();
        for name in &targets {
            if needs_real_restart_after_offline(name) || is_boot_chain_package(name) {
                reboot_pkgs.push(name.clone());
            }
        }
        state.pending.retain(|p| !targets.contains(&p.name));
    }

    // Firmware install runs only during offline boot install with SHA-256 + TPM PCR 7 guard.
    let mut applied_firmware: usize = 0;
    if opts.mode == ApplyMode::Offline && !state.firmware.is_empty() {
        applied_firmware = apply_offline_firmware(sys, &state, &mut on_event)?;
        if applied_firmware > 0 {
            state.firmware.clear();
        }
    }

    // Flatpak apply is strictly opt-in (--include-flatpak) so raye-store keeps app ownership.
    let mut applied_flatpak: usize = 0;
    if opts.include_flatpak {
        if cancel.is_cancelled() {
            let _ = close_snapshot(sys, pre_id.as_deref(), &snap_desc, &mut on_event);
            return Err(UpdateError::Cancelled);
        }
        on_event(EngineEvent::Phase {
            phase: Phase::Installing,
            percent: 85,
            message: "Applying Flatpak updates (--include-flatpak)".to_owned(),
        });
        let fp_cmd = CommandSpec::new(
            "flatpak",
            vec![
                "update".to_owned(),
                "-y".to_owned(),
                "--noninteractive".to_owned(),
            ],
        );
        let fp_out = sys.run_command_status(&fp_cmd)?;
        if fp_out.success() {
            applied_flatpak = count_flatpak_applied(&fp_out.stdout);
            on_event(EngineEvent::Package {
                source: "flatpak".to_owned(),
                name: "flatpak-runtime-and-apps".to_owned(),
                state: PackageApplyState::Installed,
                percent: 100,
            });
        } else {
            on_event(EngineEvent::Warning {
                code: "flatpak-failed".to_owned(),
                message: fp_out.combined(),
            });
        }
    }

    let post_id = close_snapshot(sys, pre_id.as_deref(), &snap_desc, &mut on_event)?;
    let snapshot = make_snapshot_meta(sys, pre_id, post_id, snap_desc, now);

    if opts.mode != ApplyMode::Offline && !reboot_pkgs.is_empty() {
        mark_reboot_required(sys, &reboot_pkgs)?;
    }

    clear_package_states(&mut state);
    state.install_percent = 0;
    state.needs_restart = !state.firmware.is_empty() || state.pending.iter().any(|p| p.restart);
    state.ready_id = UpdateState::compute_ready_id(&state.pending, &state.firmware);
    if opts.mode == ApplyMode::Offline {
        let _ = sys.remove_file_if_exists(OFFLINE_LINK_PATH);
        state.armed = None;
        state.install_attempts = 0;
    }
    state.phase = if state.pending.is_empty() && state.firmware.is_empty() {
        Phase::Idle
    } else {
        Phase::Ready
    };
    state.last_install = Some(LastInstall {
        time: now,
        count: applied_apt,
        firmware: applied_firmware,
        ok: true,
        restart_set: None,
        packages: targets,
        snapshot: snapshot.clone(),
    });
    save_run_state(sys, &mut state)?;

    let reboot_required = !reboot_pkgs.is_empty() || state.needs_restart;
    on_event(EngineEvent::Phase {
        phase: state.phase,
        percent: 100,
        message: format!(
            "Applied {applied_apt} APT, {applied_flatpak} Flatpak, {applied_firmware} firmware updates"
        ),
    });

    Ok(ApplyResult {
        state,
        applied_apt,
        applied_flatpak,
        applied_firmware,
        reboot_required,
        snapshot,
    })
}

fn apply_offline_firmware<F>(
    sys: &dyn SystemBoundary,
    state: &UpdateState,
    on_event: &mut F,
) -> Result<usize>
where
    F: FnMut(EngineEvent),
{
    // Guard TPM PCR 7 before touching system firmware (`docs/state.md` step 5).
    if sys.path_exists(RAYE_TPM_BIN) {
        let tpm = sys.run_command_status(&CommandSpec::new(
            RAYE_TPM_BIN,
            vec!["prepare-firmware".to_owned()],
        ))?;
        if !tpm.success() {
            on_event(EngineEvent::Warning {
                code: "tpm-prepare-failed".to_owned(),
                message: "raye-tpm prepare-firmware failed; skipping firmware to avoid LUKS lockout"
                    .to_owned(),
            });
            return Ok(0);
        }
    }

    let mut installed = 0usize;
    for fw in &state.firmware {
        let cab_path = format!("{FIRMWARE_CACHE_DIR}/{}.cab", fw.sha256);
        if fw.sha256.len() != 64 || !sys.path_exists(&cab_path) {
            on_event(EngineEvent::Warning {
                code: "firmware-failed".to_owned(),
                message: format!("missing cabinet for {}", fw.device),
            });
            continue;
        }
        let actual_sha = sys.sha256_file(&cab_path)?;
        if !actual_sha.eq_ignore_ascii_case(&fw.sha256) {
            on_event(EngineEvent::Warning {
                code: "firmware-failed".to_owned(),
                message: format!("SHA-256 mismatch for {} cabinet; skipping", fw.device),
            });
            continue;
        }
        let out = sys.run_command_status(&CommandSpec::new(
            "fwupdmgr",
            vec!["local-install".to_owned(), "-y".to_owned(), cab_path],
        ))?;
        if out.success() {
            installed = installed.saturating_add(1);
            on_event(EngineEvent::Package {
                source: "firmware".to_owned(),
                name: fw.device.clone(),
                state: PackageApplyState::Installed,
                percent: 100,
            });
        }
    }
    Ok(installed)
}

fn close_snapshot<F>(
    sys: &dyn SystemBoundary,
    pre_id: Option<&str>,
    desc: &str,
    on_event: &mut F,
) -> Result<Option<String>>
where
    F: FnMut(EngineEvent),
{
    let Some(id) = pre_id else {
        return Ok(None);
    };
    let post_id = sys.snapshot_hook().create_post(id, desc)?;
    on_event(EngineEvent::Snapshot {
        stage: SnapshotStage::Post,
        provider: sys.snapshot_hook().provider_name().to_owned(),
        snapshot_id: post_id.clone(),
        ok: true,
    });
    Ok(post_id)
}

fn make_snapshot_meta(
    sys: &dyn SystemBoundary,
    pre_id: Option<String>,
    post_id: Option<String>,
    description: String,
    created_at: u64,
) -> Option<SnapshotMetadata> {
    if pre_id.is_none() && post_id.is_none() {
        return None;
    }
    Some(SnapshotMetadata {
        provider: sys.snapshot_hook().provider_name().to_owned(),
        pre_id,
        post_id,
        description,
        created_at,
    })
}

fn clear_package_states(state: &mut UpdateState) {
    for p in &mut state.pending {
        p.state = None;
    }
}

fn count_flatpak_applied(stdout: &str) -> usize {
    stdout
        .lines()
        .filter(|l| l.contains("Updating ") || l.contains("Installing "))
        .count()
}
