use std::error::Error;

use raye_update_core::archive::{ArchiveProblem, UpdateChannel};
use raye_update_core::error::{ErrorCode, UpdateError};
use raye_update_core::preflight::DpkgLockState;
use raye_update_core::snapshot::SnapshotStage;
use raye_update_core::state::{
    ArmedAction, CancellationToken, FirmwareUpdate, Phase, SourceProblem, WaitReason,
};
use raye_update_engine::apply::{run_apply, ApplyMode, ApplyOptions};
use raye_update_engine::check::{run_check, CheckOptions};
use raye_update_engine::events::EngineEvent;
use raye_update_engine::repair::run_repair;
use raye_update_engine::rollback::{run_rollback, RollbackOptions};
use raye_update_engine::schedule::{
    arm_offline, arm_offline_with_options, current_channel, disarm_offline, run_archive_check,
    set_channel, trigger_check_now, trigger_install_now, CHECK_ASKED_PATH,
};
use raye_update_engine::store::{
    load_state, save_state, FIRMWARE_CACHE_DIR, OFFLINE_LINK_PATH, RAYE_TPM_BIN, STATE_PATH,
};
use raye_update_sys::fake::FakeSystem;
use raye_update_sys::traits::{CommandOutput, SystemBoundary};

type TestResult = Result<(), Box<dyn Error>>;

#[test]
fn check_splits_store_apps_reports_flatpak_by_default_and_writes_compat_state() -> TestResult {
    let sys = FakeSystem::realistic_raye_fixture();
    let cancel = CancellationToken::new();
    let mut events = Vec::new();

    let res = run_check(&sys, CheckOptions::default(), &cancel, |e| events.push(e))?;

    assert_eq!(res.state.phase, Phase::Ready);
    assert!(res.state.checked_everything);
    assert!(res.state.needs_restart);
    assert!(res.state.kernel_change);
    // raye-settings, firefox (Mozilla stays system), linux-image-7.3.8-raye = 3 system pkgs.
    assert_eq!(res.state.pending.len(), 3);
    // code (Microsoft repo) handed off to Store!
    assert_eq!(res.state.store_apps.len(), 1);
    assert_eq!(
        res.state.store_apps.first().map(|a| a.name.as_str()),
        Some("code")
    );
    // Flatpak reported by default in check!
    assert_eq!(res.flatpak_pending.len(), 1);
    assert_eq!(
        res.flatpak_pending.first().map(|f| f.app_id.as_str()),
        Some("org.gimp.GIMP")
    );

    // state.json must contain v2 + v1 compat keys.
    let raw_state = sys.read_to_string_bounded(STATE_PATH, 1024 * 1024)?;
    assert!(raw_state.contains("\"checkedEverything\": true"));
    assert!(raw_state.contains("\"storeApps\""));
    assert!(raw_state.contains("\"ready_id\""));
    Ok(())
}

#[test]
fn partial_broken_mirror_keeps_ubuntu_updates_while_all_failed_errors_without_stamping_last_check(
) -> TestResult {
    // 1) Partial failure: Raye archive missing (unpublished), Ubuntu OK.
    let sys = FakeSystem::realistic_raye_fixture();
    sys.prepend_rule(
        "update",
        CommandOutput {
            exit_code: Some(100),
            stdout: "Hit:1 https://archive.ubuntu.com/ubuntu resolute InRelease\n".to_owned(),
            stderr: "E: The repository 'mirror+file:/etc/apt/mirrors/raye.list resolute Release' does not have a Release file.\n".to_owned(),
        },
    )?;

    let cancel = CancellationToken::new();
    let res = run_check(&sys, CheckOptions::default(), &cancel, |_| {})?;
    assert!(!res.state.checked_everything);
    assert_eq!(res.state.broken_sources.len(), 1);
    assert_eq!(
        res.state.broken_sources.first().map(|b| b.problem),
        Some(SourceProblem::Missing)
    );
    assert!(res.state.last_check > 0);
    assert_eq!(res.state.pending.len(), 3);

    // 2) Total failure: BOTH repositories fail -> Phase::Error and lastCheck stays 0!
    let sys_offline = FakeSystem::realistic_raye_fixture();
    sys_offline.prepend_rule(
        "update",
        CommandOutput {
            exit_code: Some(100),
            stdout: String::new(),
            stderr: "\
W: Failed to fetch https://archive.ubuntu.com/ubuntu/dists/resolute/InRelease Temporary failure resolving 'archive.ubuntu.com'
W: Failed to fetch mirror+file:/etc/apt/mirrors/raye.list/dists/resolute/InRelease Could not resolve 'dl.rayelinux.com'
"
            .to_owned(),
        },
    )?;
    let err = run_check(&sys_offline, CheckOptions::default(), &cancel, |_| {});
    assert!(matches!(
        err,
        Err(UpdateError::Operation {
            code: ErrorCode::NoInternet,
            ..
        })
    ));
    let st = load_state(&sys_offline);
    assert_eq!(st.phase, Phase::Error);
    assert_eq!(st.last_check, 0);
    assert!(!st.checked_everything);
    Ok(())
}

#[test]
fn apply_live_uses_snapper_hooks_streams_status_and_keeps_flatpak_opt_in() -> TestResult {
    let sys = FakeSystem::realistic_raye_fixture();
    let cancel = CancellationToken::new();
    let _ = run_check(&sys, CheckOptions::default(), &cancel, |_| {})?;

    let mut events = Vec::new();
    let res = run_apply(&sys, ApplyOptions::default(), &cancel, |e| events.push(e))?;

    // Only live packages (raye-settings, firefox) installed; linux-image-7.3.8-raye remains for restart!
    assert_eq!(res.applied_apt, 2);
    assert_eq!(res.applied_flatpak, 0);
    assert_eq!(res.state.pending.len(), 1);
    assert!(res.state.needs_restart);

    // Snapshot pre & post created and recorded!
    assert!(events.iter().any(|e| matches!(
        e,
        EngineEvent::Snapshot {
            stage: SnapshotStage::Pre,
            ok: true,
            ..
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        EngineEvent::Snapshot {
            stage: SnapshotStage::Post,
            ok: true,
            ..
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        EngineEvent::Package { source, name, .. } if source == "apt" && name == "raye-settings"
    )));

    let cmds = sys.recorded_commands()?;
    // Flatpak update must NOT have been called without --include-flatpak!
    assert!(!cmds
        .iter()
        .any(|c| c.program == "flatpak" && c.args.first().map(String::as_str) == Some("update")));
    // DISABLE_APT_SNAPSHOT=yes must be set when Snapper created a pre-snapshot!
    assert!(cmds.iter().any(|c| {
        c.program == "ionice"
            && c.env.get("DISABLE_APT_SNAPSHOT").map(String::as_str) == Some("yes")
    }));

    // Now test explicit opt-in --include-flatpak!
    sys.prepend_rule(
        "flatpak update",
        CommandOutput {
            exit_code: Some(0),
            stdout: "Updating org.gimp.GIMP/x86_64/stable\n".to_owned(),
            stderr: String::new(),
        },
    )?;
    let res_fp = run_apply(
        &sys,
        ApplyOptions {
            mode: ApplyMode::Live,
            include_flatpak: true,
            user_requested: true,
        },
        &cancel,
        |_| {},
    )?;
    assert_eq!(res_fp.applied_flatpak, 1);
    Ok(())
}

#[test]
fn busy_dpkg_lock_defers_cleanly_in_both_check_and_repair() -> TestResult {
    let sys = FakeSystem::realistic_raye_fixture();
    sys.set_dpkg_lock(DpkgLockState::Busy)?;
    let cancel = CancellationToken::new();

    let check_res = run_check(&sys, CheckOptions::default(), &cancel, |_| {})?;
    assert_eq!(check_res.state.phase, Phase::Waiting);
    assert_eq!(check_res.state.wait_reason, WaitReason::Busy);

    let rep = run_repair(&sys, |_| {})?;
    assert!(rep.busy);
    assert!(!rep.ran_dpkg_configure);
    Ok(())
}

#[test]
fn repair_heals_interrupted_install_and_aborts_on_protected_package_removal() -> TestResult {
    // 1) Protected package removal guard: must abort before running apt-get -f install!
    let sys_prot = FakeSystem::realistic_raye_fixture();
    sys_prot.set_dpkg_journal_dirty(true)?;
    sys_prot.prepend_rule(
        "-f install",
        CommandOutput {
            exit_code: Some(0),
            stdout: "Remv raye-desktop [2.0.0]\n".to_owned(),
            stderr: String::new(),
        },
    )?;

    let err = run_repair(&sys_prot, |_| {});
    assert!(matches!(
        err,
        Err(UpdateError::ProtectedPackageRemoval { ref package }) if package == "raye-desktop"
    ));
    let st = load_state(&sys_prot);
    assert_eq!(st.phase, Phase::Error);
    assert_eq!(
        st.error.as_ref().map(|e| e.code),
        Some(ErrorCode::RepairFailed)
    );

    // 2) Clean recovery + Clang-kernel NVIDIA DKMS swap!
    let sys_heal = FakeSystem::realistic_raye_fixture();
    sys_heal.prepend_rule(
        "dpkg-query -W -f=${Package} ${db:Status-Abbrev}\n linux-image-*",
        CommandOutput {
            exit_code: Some(0),
            stdout: "linux-image-7.3.8-raye ii\n".to_owned(),
            stderr: String::new(),
        },
    )?;
    sys_heal.prepend_rule(
        "dpkg-query -W -f=${Package} ${db:Status-Abbrev}\n nvidia-dkms-*",
        CommandOutput {
            exit_code: Some(0),
            stdout: "nvidia-dkms-570-open iF\n".to_owned(),
            stderr: String::new(),
        },
    )?;
    sys_heal.prepend_rule(
        "linux-modules-nvidia-570-open-raye nvidia-dkms-570-open-",
        CommandOutput {
            exit_code: Some(0),
            stdout: "Inst linux-modules-nvidia-570-open-raye\nRemv nvidia-dkms-570-open\n"
                .to_owned(),
            stderr: String::new(),
        },
    )?;
    let rep = run_repair(&sys_heal, |_| {})?;
    assert_eq!(
        rep.nvidia_swapped,
        vec!["nvidia-dkms-570-open->linux-modules-nvidia-570-open-raye"]
    );
    Ok(())
}

#[test]
fn repair_without_room_says_what_is_full_not_a_package() -> TestResult {
    let sys = FakeSystem::realistic_raye_fixture();
    sys.set_dpkg_journal_dirty(true)?;
    sys.prepend_rule(
        "dpkg --configure -a",
        CommandOutput {
            exit_code: Some(1),
            stdout: "update-initramfs: Generating /boot/initrd.img-7.0.0-56-generic\n".to_owned(),
            stderr: "cat: -: No space left on device\n\
                     dpkg: error processing package initramfs-tools (--configure):\n"
                .to_owned(),
        },
    )?;
    assert!(run_repair(&sys, |_| {}).is_err());
    let st = load_state(&sys);
    assert_eq!(st.phase, Phase::Error);
    assert_eq!(st.error.map(|e| e.code), Some(ErrorCode::BootFull));
    Ok(())
}

#[test]
fn offline_firmware_skips_install_when_raye_tpm_prepare_fails() -> TestResult {
    let sys = FakeSystem::realistic_raye_fixture();
    let mut state = load_state(&sys);
    let cab_bytes = b"firmware-cabinet-payload";
    let sha = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_owned();
    state.firmware.push(FirmwareUpdate {
        device: "System Firmware".to_owned(),
        device_id: "dev-1".to_owned(),
        from: "1.0".to_owned(),
        to: "1.1".to_owned(),
        summary: "BIOS update".to_owned(),
        size: 24,
        sha256: sha.clone(),
        location: "https://fwupd.org/test.cab".to_owned(),
        needs_power: true,
    });
    save_state(&sys, &mut state)?;
    sys.write_mock_file(format!("{FIRMWARE_CACHE_DIR}/{sha}.cab"), cab_bytes.to_vec())?;
    sys.write_mock_file(RAYE_TPM_BIN, b"bin".to_vec())?;
    sys.prepend_rule(
        "prepare-firmware",
        CommandOutput {
            exit_code: Some(1),
            stdout: String::new(),
            stderr: "TPM busy".to_owned(),
        },
    )?;

    let cancel = CancellationToken::new();
    let mut warnings = Vec::new();
    let res = run_apply(
        &sys,
        ApplyOptions {
            mode: ApplyMode::Offline,
            include_flatpak: false,
            user_requested: true,
        },
        &cancel,
        |e| {
            if let EngineEvent::Warning { code, .. } = e {
                warnings.push(code);
            }
        },
    )?;
    assert_eq!(res.applied_firmware, 0);
    assert!(warnings.contains(&"tpm-prepare-failed".to_owned()));
    Ok(())
}

#[test]
fn arm_disarm_channel_and_archive_check_work_end_to_end() -> TestResult {
    let sys = FakeSystem::realistic_raye_fixture();
    let cancel = CancellationToken::new();
    let _ = run_check(&sys, CheckOptions::default(), &cancel, |_| {})?;

    let armed = arm_offline(&sys, ArmedAction::Restart, 0)?;
    assert_eq!(armed.phase, Phase::Armed);
    assert_eq!(
        sys.read_symlink("/system-update").as_deref(),
        Some("/var/lib/raye-update/offline")
    );

    let disarmed = disarm_offline(&sys)?;
    assert_eq!(disarmed.phase, Phase::Ready);
    assert!(sys.read_symlink("/system-update").is_none());

    assert_eq!(current_channel(&sys), UpdateChannel::Stable);
    let _ = set_channel(&sys, UpdateChannel::Beta)?;
    assert_eq!(current_channel(&sys), UpdateChannel::Beta);
    let _ = set_channel(&sys, UpdateChannel::Stable)?;
    assert_eq!(current_channel(&sys), UpdateChannel::Stable);

    // Archive check with release=true and empty pin must report KeyNotPinned!
    let pin = "0123456789ABCDEF0123456789ABCDEF01234567";
    sys.prepend_rule(
        "gpg --with-colons --show-keys",
        CommandOutput {
            exit_code: Some(0),
            stdout: format!(
                "pub:-:4096:1:AAA:1700000000:::-:::scESC::::::23::0:\nfpr:::::::::{pin}:\n"
            ),
            stderr: String::new(),
        },
    )?;
    let unpinned = run_archive_check(&sys, None, None, Some(&[]), true);
    assert!(unpinned.problems.contains(&ArchiveProblem::KeyNotPinned));

    let pinned_ok = run_archive_check(&sys, None, None, Some(&[pin]), true);
    assert!(pinned_ok.problems.is_empty());
    Ok(())
}

#[test]
fn lock_contention_emits_waiting_for_lock_events_and_supports_recovery_and_timeout() -> TestResult {
    // 1) Transient lock on /var/lib/apt/lists/lock clears after 2 retries -> recovers cleanly!
    let sys_recover = FakeSystem::realistic_raye_fixture();
    sys_recover.set_transient_lock("/var/lib/apt/lists/lock", Some(2))?;
    let cancel = CancellationToken::new();
    let mut lock_events = Vec::new();
    let res = run_check(&sys_recover, CheckOptions::default(), &cancel, |e| {
        if let EngineEvent::WaitingForLock {
            attempt, lock_path, ..
        } = e
        {
            lock_events.push((attempt, lock_path));
        }
    })?;
    assert_eq!(res.state.phase, Phase::Ready);
    assert_eq!(lock_events.len(), 2);
    assert_eq!(
        lock_events.first().map(|(_, p)| p.as_str()),
        Some("/var/lib/apt/lists/lock")
    );

    // 2) Permanent lock on /var/lib/dpkg/lock-frontend -> exhausts bounded retries & fails explicitly!
    let sys_timeout = FakeSystem::realistic_raye_fixture();
    sys_timeout.set_transient_lock("/var/lib/dpkg/lock-frontend", None)?;
    let mut timeout_events = 0usize;
    let err = run_apply(&sys_timeout, ApplyOptions::default(), &cancel, |e| {
        if matches!(e, EngineEvent::WaitingForLock { .. }) {
            timeout_events = timeout_events.saturating_add(1);
        }
    });
    assert!(matches!(err, Err(UpdateError::LockBusy { .. })));
    assert_eq!(timeout_events, 5);
    Ok(())
}

#[test]
fn unprivileged_apply_and_repair_emit_structured_elevation_errors() -> TestResult {
    let sys = FakeSystem::realistic_raye_fixture();
    sys.set_is_root(false)?;
    sys.set_pkexec_available(true)?;
    let cancel = CancellationToken::new();

    let err_denied = run_apply(&sys, ApplyOptions::default(), &cancel, |_| {});
    assert!(matches!(err_denied, Err(UpdateError::ElevationDenied { .. })));
    assert_eq!(
        err_denied.err().map(|e| e.code()),
        Some(ErrorCode::ElevationDenied)
    );

    sys.set_pkexec_available(false)?;
    let err_unavail = run_repair(&sys, |_| {});
    assert!(matches!(
        err_unavail,
        Err(UpdateError::ElevationUnavailable { .. })
    ));
    assert_eq!(
        err_unavail.err().map(|e| e.code()),
        Some(ErrorCode::ElevationUnavailable)
    );
    Ok(())
}

#[test]
fn snapper_rollback_uses_last_pre_snapshot_and_supports_dry_run_and_apply() -> TestResult {
    let sys = FakeSystem::realistic_raye_fixture();
    sys.set_last_pre_snapshot(Some("142".to_owned()))?;

    let mut events = Vec::new();
    let dry = run_rollback(
        &sys,
        RollbackOptions {
            snapshot_id: None,
            dry_run: true,
        },
        |e| events.push(e),
    )?;
    assert_eq!(dry.snapshot_id, "142");
    assert!(dry.dry_run);
    assert!(!dry.prepared);
    assert!(events.iter().any(|e| matches!(
        e,
        EngineEvent::Snapshot {
            stage: SnapshotStage::Rollback,
            ok: true,
            ..
        }
    )));

    let live = run_rollback(
        &sys,
        RollbackOptions {
            snapshot_id: None,
            dry_run: false,
        },
        |_| {},
    )?;
    assert_eq!(live.snapshot_id, "142");
    assert!(live.prepared);
    assert!(live.reboot_required);
    assert_eq!(
        sys.recorded_rollbacks()?,
        vec![("142".to_owned(), true), ("142".to_owned(), false)]
    );
    Ok(())
}

#[test]
fn rollback_is_refused_when_pkexec_started_it() -> TestResult {
    let sys = FakeSystem::realistic_raye_fixture();
    sys.set_last_pre_snapshot(Some("142".to_owned()))?;
    sys.set_started_by_pkexec(true)?;

    let live = run_rollback(
        &sys,
        RollbackOptions {
            snapshot_id: Some("142".to_owned()),
            dry_run: false,
        },
        |_| {},
    );

    assert!(matches!(live, Err(UpdateError::ElevationDenied { .. })));
    assert!(sys.recorded_rollbacks()?.is_empty());
    let dry = run_rollback(
        &sys,
        RollbackOptions {
            snapshot_id: None,
            dry_run: true,
        },
        |_| {},
    )?;
    assert!(dry.dry_run);
    Ok(())
}

#[test]
fn arm_now_exit_codes_and_check_install_now_triggers() -> TestResult {
    // 1) Empty readyId -> NothingToArm (exit code 3)
    let sys_empty = FakeSystem::realistic_raye_fixture();
    let empty_err = arm_offline_with_options(&sys_empty, ArmedAction::Restart, 0, false)
        .err()
        .ok_or("expected NothingToArm error")?;
    assert!(matches!(empty_err, UpdateError::NothingToArm));
    assert_eq!(empty_err.exit_code(), 3);

    // 2) Combining --at and --now -> Validation (exit code 2)
    let combo_err =
        arm_offline_with_options(&sys_empty, ArmedAction::Restart, 1_800_000_000, true)
            .err()
            .ok_or("expected Validation error")?;
    assert_eq!(combo_err.exit_code(), 2);

    // 3) Another tool owns /system-update -> AnotherToolArmed (exit code 4)
    let sys_other = FakeSystem::realistic_raye_fixture();
    let cancel = CancellationToken::new();
    run_check(&sys_other, CheckOptions::default(), &cancel, |_| {})?;
    sys_other.create_symlink("/var/lib/PackageKit/prepared-update", OFFLINE_LINK_PATH)?;
    let other_err = arm_offline_with_options(&sys_other, ArmedAction::Restart, 0, false)
        .err()
        .ok_or("expected AnotherToolArmed error")?;
    assert!(matches!(other_err, UpdateError::AnotherToolArmed { .. }));
    assert_eq!(other_err.exit_code(), 4);

    // 4) arm --then shutdown --now reboots into offline install and records then=shutdown
    let sys_now = FakeSystem::realistic_raye_fixture();
    run_check(&sys_now, CheckOptions::default(), &cancel, |_| {})?;
    let armed_now = arm_offline_with_options(&sys_now, ArmedAction::Shutdown, 0, true)?;
    assert_eq!(armed_now.phase, Phase::Armed);
    assert_eq!(
        armed_now.armed.as_ref().map(|a| (a.then, a.after_install)),
        Some((ArmedAction::Shutdown, false))
    );
    let cmds = sys_now.recorded_commands()?;
    assert!(cmds
        .iter()
        .any(|c| c.program == "systemctl" && c.args == ["--no-block", "reboot"]));

    // 5) arm --now while a live install is in progress defers reboot via afterInstall=true
    let sys_live = FakeSystem::realistic_raye_fixture();
    run_check(&sys_live, CheckOptions::default(), &cancel, |_| {})?;
    let mut live_st = load_state(&sys_live);
    live_st.phase = Phase::Installing;
    live_st.armed = None;
    save_state(&sys_live, &mut live_st)?;
    let deferred = arm_offline_with_options(&sys_live, ArmedAction::Restart, 0, true)?;
    assert_eq!(deferred.phase, Phase::Armed);
    assert_eq!(deferred.armed.as_ref().map(|a| a.after_install), Some(true));
    assert!(!sys_live
        .recorded_commands()?
        .iter()
        .any(|c| c.program == "systemctl" && c.args == ["--no-block", "reboot"]));

    // 6) check-now writes CHECK_ASKED_PATH and starts raye-update.service non-blocking
    let sys_trig = FakeSystem::realistic_raye_fixture();
    let chk = trigger_check_now(&sys_trig)?;
    assert_eq!(chk.unit, "raye-update.service");
    assert!(chk.triggered);
    assert!(sys_trig.path_exists(CHECK_ASKED_PATH));

    // 7) install-now starts raye-update-live@now.service non-blocking
    let inst = trigger_install_now(&sys_trig)?;
    assert_eq!(inst.unit, "raye-update-live@now.service");
    assert!(inst.triggered);
    let trig_cmds = sys_trig.recorded_commands()?;
    assert!(trig_cmds.iter().any(|c| {
        c.program == "systemctl" && c.args == ["start", "--no-block", "raye-update.service"]
    }));
    assert!(trig_cmds.iter().any(|c| {
        c.program == "systemctl"
            && c.args == ["start", "--no-block", "raye-update-live@now.service"]
    }));

    // 8) Unprivileged check-now / install-now emit structured elevation error
    sys_trig.set_is_root(false)?;
    assert!(matches!(
        trigger_check_now(&sys_trig),
        Err(UpdateError::ElevationDenied { .. })
    ));
    assert!(matches!(
        trigger_install_now(&sys_trig),
        Err(UpdateError::ElevationDenied { .. })
    ));

    Ok(())
}
