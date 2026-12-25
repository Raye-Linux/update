use raye_update_core::apt_parse::{
    classify_apt_error, extract_failing_package, first_protected_removal, is_lock_error,
    parse_removals, what_is_full,
};
use raye_update_core::error::{ErrorCode, Result, UpdateError};
use raye_update_core::policy::{
    base_package_name, is_raye_kernel_image, nvidia_dkms_branch,
};
use raye_update_core::preflight::DpkgLockState;
use raye_update_core::state::{CancellationToken, Phase, StateError, WaitReason};
use raye_update_sys::traits::{CommandSpec, SystemBoundary};
use serde::{Deserialize, Serialize};

use crate::events::EngineEvent;
use crate::store::{
    base_apt_opts, load_state, require_root_or_elevation, save_run_state, wait_for_package_locks,
    DEFAULT_LOCK_BASE_BACKOFF_MS, DEFAULT_LOCK_RETRIES,
};

/// Structured outcome of the self-heal / repair pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairReport {
    pub needed_repair: bool,
    pub repaired: bool,
    pub busy: bool,
    pub nvidia_swapped: Vec<String>,
    pub ran_dpkg_configure: bool,
    pub ran_apt_fix_broken: bool,
}

/// Checks whether dpkg/apt was left interrupted (`dpkg/updates` journal, `dpkg --audit`,
/// or `apt-get -s -f install` reporting repairs needed).
pub fn dpkg_needs_repair(sys: &dyn SystemBoundary) -> Result<bool> {
    if sys.dpkg_journal_dirty() {
        return Ok(true);
    }
    let audit = sys.run_command_status(&CommandSpec::new(
        "dpkg",
        vec!["--audit".to_owned()],
    ))?;
    if !audit.stdout.trim().is_empty() {
        return Ok(true);
    }
    let (needed, _) = probe_fix_broken_plan(sys)?;
    Ok(needed)
}

fn probe_fix_broken_plan(sys: &dyn SystemBoundary) -> Result<(bool, String)> {
    let mut args = vec!["-s".to_owned()];
    args.extend(base_apt_opts());
    args.push("-f".to_owned());
    args.push("install".to_owned());

    let out = sys.run_command_status(&CommandSpec::new("apt-get", args).with_apt_env())?;
    let combined = out.combined();
    let has_actions = out.stdout.lines().any(|l| {
        l.starts_with("Inst ") || l.starts_with("Remv ") || l.starts_with("Conf ")
    });
    let refused = !out.success()
        && matches!(
            classify_apt_error(&combined),
            ErrorCode::Interrupted | ErrorCode::Broken
        );
    Ok((has_actions || refused, combined))
}

fn query_dpkg_installed(sys: &dyn SystemBoundary, pattern: &str) -> Vec<String> {
    let spec = CommandSpec::new(
        "dpkg-query",
        vec![
            "-W".to_owned(),
            "-f=${Package} ${db:Status-Abbrev}\n".to_owned(),
            pattern.to_owned(),
        ],
    );
    let Ok(out) = sys.run_command_status(&spec) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for line in out.stdout.lines() {
        let mut parts = line.split_whitespace();
        let Some(pkg) = parts.next() else {
            continue;
        };
        let Some(status) = parts.next() else {
            continue;
        };
        let second = status.as_bytes().get(1).copied().unwrap_or(0);
        if matches!(second, b'i' | b'F' | b'U' | b'H' | b'W' | b't') {
            found.push(base_package_name(pkg).to_owned());
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Replaces incompatible `nvidia-dkms-<branch>` packages with Raye's prebuilt
/// `linux-modules-nvidia-<branch>-raye` modules on Clang-built Raye kernels.
fn swap_nvidia_dkms(sys: &dyn SystemBoundary) -> Result<Vec<String>> {
    let kernels = query_dpkg_installed(sys, "linux-image-*");
    if !kernels.iter().any(|k| is_raye_kernel_image(k)) {
        return Ok(Vec::new());
    }

    let mut swapped = Vec::new();
    for pkg in query_dpkg_installed(sys, "nvidia-dkms-*") {
        let Some(branch) = nvidia_dkms_branch(&pkg) else {
            continue;
        };
        let prebuilt = format!("linux-modules-nvidia-{branch}-raye");
        let show = sys.run_command_status(&CommandSpec::new(
            "apt-cache",
            vec!["show".to_owned(), prebuilt.clone()],
        ))?;
        if !show.success() {
            continue;
        }

        // Simulate first: only proceed if the swap removes ONLY the dkms package itself.
        let mut sim_args = vec!["-s".to_owned()];
        sim_args.extend(base_apt_opts());
        sim_args.extend([
            "-y".to_owned(),
            "install".to_owned(),
            prebuilt.clone(),
            format!("{pkg}-"),
        ]);
        let sim = sys.run_command_status(&CommandSpec::new("apt-get", sim_args).with_apt_env())?;
        let removed = parse_removals(&sim.stdout);
        if !sim.success() || removed != vec![pkg.clone()] {
            continue;
        }

        let mut apply_args = vec![
            "-c2".to_owned(),
            "-n7".to_owned(),
            "apt-get".to_owned(),
        ];
        apply_args.extend(base_apt_opts());
        apply_args.extend([
            "-y".to_owned(),
            "install".to_owned(),
            prebuilt.clone(),
            format!("{pkg}-"),
        ]);
        let apply =
            sys.run_command_status(&CommandSpec::new("ionice", apply_args).with_apt_env())?;
        if apply.success() {
            swapped.push(format!("{pkg}->{prebuilt}"));
        }
    }
    Ok(swapped)
}

/// Runs Raye's full self-heal recovery sequence:
/// 1. Non-blocking dpkg lock check (returns `busy: true` instead of failing).
/// 2. Clang-kernel NVIDIA DKMS swap to prebuilt Raye modules.
/// 3. `dpkg --configure -a --force-confdef --force-confold`.
/// 4. `apt-get -s -f install` protected-package removal guard.
/// 5. `apt-get -o Acquire::Retries=8 -y -f install`.
pub fn run_repair<F>(sys: &dyn SystemBoundary, mut on_event: F) -> Result<RepairReport>
where
    F: FnMut(EngineEvent),
{
    require_root_or_elevation(sys, "repair")?;

    let no_cancel = CancellationToken::new();
    if sys.check_dpkg_lock() == DpkgLockState::Busy {
        let acquired = wait_for_package_locks(
            sys,
            DEFAULT_LOCK_RETRIES,
            DEFAULT_LOCK_BASE_BACKOFF_MS,
            &no_cancel,
            &mut on_event,
        )?;
        if !acquired {
            on_event(EngineEvent::Warning {
                code: "busy".to_owned(),
                message: "Another package manager holds the dpkg lock; skipping repair".to_owned(),
            });
            return Ok(RepairReport {
                needed_repair: false,
                repaired: false,
                busy: true,
                nvidia_swapped: Vec::new(),
                ran_dpkg_configure: false,
                ran_apt_fix_broken: false,
            });
        }
    }

    let nvidia_swapped = swap_nvidia_dkms(sys)?;
    if !dpkg_needs_repair(sys)? {
        return Ok(RepairReport {
            needed_repair: false,
            repaired: false,
            busy: false,
            nvidia_swapped,
            ran_dpkg_configure: false,
            ran_apt_fix_broken: false,
        });
    }

    let mut state = load_state(sys);
    let prev_phase = state.phase;
    state.phase = Phase::Repairing;
    state.wait_reason = WaitReason::None;
    save_run_state(sys, &mut state)?;

    on_event(EngineEvent::Phase {
        phase: Phase::Repairing,
        percent: 20,
        message: "Interrupted package state detected; running dpkg --configure -a".to_owned(),
    });

    let cfg_out = sys.run_command_status(
        &CommandSpec::new(
            "ionice",
            vec![
                "-c2".to_owned(),
                "-n7".to_owned(),
                "dpkg".to_owned(),
                "--configure".to_owned(),
                "-a".to_owned(),
                "--force-confdef".to_owned(),
                "--force-confold".to_owned(),
            ],
        )
        .with_apt_env(),
    )?;
    if !cfg_out.success()
        && (is_lock_error(&cfg_out.combined()) || sys.check_dpkg_lock() == DpkgLockState::Busy)
    {
        state.phase = if matches!(prev_phase, Phase::Error | Phase::Repairing) {
            Phase::Idle
        } else {
            prev_phase
        };
        state.error = None;
        save_run_state(sys, &mut state)?;
        return Ok(RepairReport {
            needed_repair: true,
            repaired: false,
            busy: true,
            nvidia_swapped,
            ran_dpkg_configure: true,
            ran_apt_fix_broken: false,
        });
    }

    let (plan_needed, sim_text) = probe_fix_broken_plan(sys)?;
    if let Some(protected) = first_protected_removal(&sim_text) {
        let msg = format!("repairing would remove {protected}");
        state.phase = Phase::Error;
        state.error = Some(StateError {
            code: ErrorCode::RepairFailed,
            detail: msg,
        });
        save_run_state(sys, &mut state)?;
        return Err(UpdateError::ProtectedPackageRemoval { package: protected });
    }

    let mut ran_apt_fix = false;
    let mut repair_log = sim_text;
    let mut said = cfg_out.combined();
    if plan_needed {
        on_event(EngineEvent::Phase {
            phase: Phase::Repairing,
            percent: 60,
            message: "Fixing broken dependencies with apt-get -f install".to_owned(),
        });
        ran_apt_fix = true;
        let mut fix_args = vec!["-c2".to_owned(), "-n7".to_owned(), "apt-get".to_owned()];
        fix_args.extend(base_apt_opts());
        fix_args.extend([
            "-o".to_owned(),
            "Acquire::Retries=8".to_owned(),
            "-y".to_owned(),
            "-f".to_owned(),
            "install".to_owned(),
        ]);
        let fix_out = sys.run_command_status(&CommandSpec::new("ionice", fix_args).with_apt_env())?;
        repair_log.push('\n');
        repair_log.push_str(&fix_out.combined());
        said.push('\n');
        said.push_str(&fix_out.combined());
        if !fix_out.success() {
            let _ = sys.run_command_status(
                &CommandSpec::new(
                    "ionice",
                    vec![
                        "-c2".to_owned(),
                        "-n7".to_owned(),
                        "dpkg".to_owned(),
                        "--configure".to_owned(),
                        "-a".to_owned(),
                        "--force-confdef".to_owned(),
                        "--force-confold".to_owned(),
                    ],
                )
                .with_apt_env(),
            );
        }
    }

    if dpkg_needs_repair(sys)? {
        if sys.check_dpkg_lock() == DpkgLockState::Busy || is_lock_error(&repair_log) {
            state.phase = if matches!(prev_phase, Phase::Error | Phase::Repairing) {
                Phase::Idle
            } else {
                prev_phase
            };
            state.error = None;
            save_run_state(sys, &mut state)?;
            return Ok(RepairReport {
                needed_repair: true,
                repaired: false,
                busy: true,
                nvidia_swapped,
                ran_dpkg_configure: true,
                ran_apt_fix_broken: ran_apt_fix,
            });
        }
        // no repair ends without room: the reason is what helps, not a package
        if let Some((code, detail)) = what_is_full(&said) {
            state.phase = Phase::Error;
            state.error = Some(StateError {
                code,
                detail: detail.clone(),
            });
            save_run_state(sys, &mut state)?;
            return Err(UpdateError::Operation { code, detail });
        }
        let audit_out = sys
            .run_command_status(&CommandSpec::new("dpkg", vec!["--audit".to_owned()]))
            .map(|o| o.stdout)
            .unwrap_or_default();
        let pkg = extract_failing_package(&repair_log)
            .or_else(|| extract_failing_package(&audit_out))
            .unwrap_or_else(|| "dpkg state still inconsistent after repair".to_owned());
        state.phase = Phase::Error;
        state.error = Some(StateError {
            code: ErrorCode::RepairFailed,
            detail: pkg.clone(),
        });
        save_run_state(sys, &mut state)?;
        return Err(UpdateError::Operation {
            code: ErrorCode::RepairFailed,
            detail: pkg,
        });
    }

    state.phase = if matches!(prev_phase, Phase::Error | Phase::Repairing) {
        Phase::Idle
    } else {
        prev_phase
    };
    state.error = None;
    save_run_state(sys, &mut state)?;

    on_event(EngineEvent::Phase {
        phase: state.phase,
        percent: 100,
        message: "Interrupted package state repaired cleanly".to_owned(),
    });

    Ok(RepairReport {
        needed_repair: true,
        repaired: true,
        busy: false,
        nvidia_swapped,
        ran_dpkg_configure: true,
        ran_apt_fix_broken: ran_apt_fix,
    })
}
