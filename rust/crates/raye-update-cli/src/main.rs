use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

use raye_update_cli::{write_json_line, DaemonSession, RpcErrorBody, RpcMessage, RpcResponse};
use raye_update_core::archive::UpdateChannel;
use raye_update_core::state::{ArmedAction, CancellationToken};
use raye_update_engine::apply::{run_apply, ApplyMode, ApplyOptions};
use raye_update_engine::check::{run_check, CheckOptions};
use raye_update_engine::events::EngineEvent;
use raye_update_engine::repair::run_repair;
use raye_update_engine::rollback::{run_rollback, RollbackOptions};
use raye_update_engine::schedule::{
    arm_offline_with_options, current_channel, disarm_offline, generate_diagnostic, pause_updates,
    resume_updates, run_archive_check, set_active_hours, set_auto_restart, set_channel,
    trigger_check_now, trigger_install_now,
};
use raye_update_engine::store::load_state;
use raye_update_sys::fake::FakeSystem;
use raye_update_sys::linux::LinuxSystem;
use raye_update_sys::traits::SystemBoundary;

fn main() -> ExitCode {
    let mut dry_run = false;
    let mut json_mode = false;
    let mut positional: Vec<String> = Vec::new();
    let mut sub_flags: Vec<String> = Vec::new();

    for arg in env::args().skip(1) {
        match arg.as_str() {
            "--dry-run" => {
                dry_run = true;
                continue;
            }
            "--json" => {
                json_mode = true;
                continue;
            }
            "-h" | "--help" if positional.is_empty() => {
                let _ = write_usage(&mut io::stdout().lock());
                return ExitCode::SUCCESS;
            }
            _ => {}
        }
        if positional.is_empty() {
            positional.push(arg);
        } else {
            sub_flags.push(arg);
        }
    }

    let linux_sys = LinuxSystem::new();
    let fake_sys = FakeSystem::realistic_raye_fixture();
    let sys: &dyn SystemBoundary = if dry_run { &fake_sys } else { &linux_sys };
    let cmd = positional.first().map_or("status", String::as_str);

    match cmd {
        "serve" => {
            let mut session = DaemonSession::new(sys);
            let stdin = io::stdin();
            let stdout = io::stdout();
            if let Err(err) = session.serve_streams(stdin.lock(), stdout.lock()) {
                let _ = writeln!(io::stderr().lock(), "raye-update-rs serve error: {err}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        "status" => cmd_status(sys, json_mode),
        "paused" => cmd_paused(sys, json_mode),
        "check" => cmd_check(sys, &sub_flags, json_mode),
        "check-now" => cmd_check_now(sys, json_mode),
        "install-now" => cmd_install_now(sys, json_mode),
        "apply" | "upgrade" => cmd_apply(sys, &sub_flags, json_mode),
        "repair" => cmd_repair(sys, json_mode),
        "rollback" => cmd_rollback(sys, &sub_flags, dry_run, json_mode),
        "arm" => cmd_arm(sys, &sub_flags, json_mode),
        "disarm" => cmd_disarm(sys, json_mode),
        "pause" => cmd_pause(sys, &sub_flags, json_mode),
        "resume" => cmd_resume(sys, json_mode),
        "active-hours" => cmd_active_hours(sys, &sub_flags, json_mode),
        "auto-restart" => cmd_auto_restart(sys, &sub_flags, json_mode),
        "channel" => cmd_channel(sys, &sub_flags, json_mode),
        "archive-check" => cmd_archive_check(sys, &sub_flags),
        "diagnostic" => {
            let text = generate_diagnostic(sys);
            let _ = io::stdout().lock().write_all(text.as_bytes());
            ExitCode::SUCCESS
        }
        other => {
            let _ = writeln!(io::stderr().lock(), "unknown command: {other}");
            let _ = write_usage(&mut io::stderr().lock());
            ExitCode::from(2)
        }
    }
}

fn cmd_status(sys: &dyn SystemBoundary, json_mode: bool) -> ExitCode {
    let state = load_state(sys);
    let mut out = io::stdout().lock();
    match state.to_compat_json() {
        Ok(data) => {
            if json_mode {
                let _ = write_json_line(
                    &mut out,
                    &RpcMessage::Response {
                        id: None,
                        response: RpcResponse::Ok { data },
                    },
                );
            } else if let Ok(pretty) = serde_json::to_string_pretty(&data) {
                let _ = writeln!(out, "{pretty}");
            } else {
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            let _ = writeln!(io::stderr().lock(), "serialization error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_paused(sys: &dyn SystemBoundary, json_mode: bool) -> ExitCode {
    const NOT_PAUSED: u8 = 10;
    let state = load_state(sys);
    let paused = state.paused_until > sys.now_unix();
    let mut out = io::stdout().lock();
    if json_mode {
        let _ = write_json_line(
            &mut out,
            &RpcMessage::Response {
                id: None,
                response: RpcResponse::Ok {
                    data: serde_json::json!({
                        "paused": paused,
                        "pausedUntil": state.paused_until,
                    }),
                },
            },
        );
    } else if paused {
        let _ = writeln!(out, "paused until {}", state.paused_until);
    }
    if paused {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(NOT_PAUSED)
    }
}

fn cmd_check(sys: &dyn SystemBoundary, flags: &[String], json_mode: bool) -> ExitCode {
    let mut opts = CheckOptions::default();
    let mut json = json_mode;
    for f in flags {
        match f.as_str() {
            "--no-flatpak" => opts.include_flatpak = false,
            "--no-firmware" => opts.include_firmware = false,
            "--auto" => opts.user_requested = false,
            "--json" => json = true,
            _ => {}
        }
    }

    let cancel = CancellationToken::new();
    let mut out = io::stdout().lock();
    let res = run_check(sys, opts, &cancel, |event| {
        if json {
            let _ = write_json_line(&mut out, &RpcMessage::Event { id: None, event });
        } else {
            print_human_event(&mut out, &event);
        }
    });

    emit_result(&mut out, res, json, |r, w| {
        writeln!(
            w,
            "Check complete: {} system update(s), {} Store app(s), {} Flatpak update(s), {} firmware update(s).",
            r.state.pending.len(),
            r.state.store_apps.len(),
            r.flatpak_pending.len(),
            r.state.firmware.len()
        )
    })
}

fn cmd_apply(sys: &dyn SystemBoundary, flags: &[String], json_mode: bool) -> ExitCode {
    let mut opts = ApplyOptions::default();
    let mut json = json_mode;
    let mut iter = flags.iter();
    while let Some(f) = iter.next() {
        match f.as_str() {
            "--include-flatpak" => opts.include_flatpak = true,
            "--auto" => opts.user_requested = false,
            "--json" => json = true,
            "--mode" => {
                if let Some(m) = iter.next() {
                    opts.mode = match m.as_str() {
                        "live" => ApplyMode::Live,
                        "offline" => ApplyMode::Offline,
                        "all" => ApplyMode::All,
                        other => {
                            let _ = writeln!(io::stderr().lock(), "invalid --mode: {other}");
                            return ExitCode::from(2);
                        }
                    };
                }
            }
            _ => {}
        }
    }

    let cancel = CancellationToken::new();
    let mut out = io::stdout().lock();
    let res = run_apply(sys, opts, &cancel, |event| {
        if json {
            let _ = write_json_line(&mut out, &RpcMessage::Event { id: None, event });
        } else {
            print_human_event(&mut out, &event);
        }
    });

    emit_result(&mut out, res, json, |r, w| {
        writeln!(
            w,
            "Apply complete: {} APT, {} Flatpak, {} firmware (reboot required: {}).",
            r.applied_apt, r.applied_flatpak, r.applied_firmware, r.reboot_required
        )
    })
}

fn cmd_repair(sys: &dyn SystemBoundary, json_mode: bool) -> ExitCode {
    let mut out = io::stdout().lock();
    let res = run_repair(sys, |event| {
        if json_mode {
            let _ = write_json_line(&mut out, &RpcMessage::Event { id: None, event });
        } else {
            print_human_event(&mut out, &event);
        }
    });

    emit_result(&mut out, res, json_mode, |r, w| {
        if r.busy {
            writeln!(w, "dpkg is currently busy with another install; no repair needed.")
        } else if !r.needed_repair {
            writeln!(w, "Package database is healthy; no repair needed.")
        } else {
            writeln!(
                w,
                "Repair completed (dpkg_configure={}, apt_fix_broken={}, nvidia_swapped={}).",
                r.ran_dpkg_configure,
                r.ran_apt_fix_broken,
                r.nvidia_swapped.len()
            )
        }
    })
}

fn cmd_rollback(
    sys: &dyn SystemBoundary,
    flags: &[String],
    global_dry_run: bool,
    json_mode: bool,
) -> ExitCode {
    let mut snapshot_id: Option<String> = None;
    let mut dry_run = global_dry_run;
    let mut json = json_mode;
    let mut iter = flags.iter();
    while let Some(f) = iter.next() {
        match f.as_str() {
            "--dry-run" => dry_run = true,
            "--json" => json = true,
            "--snapshot-id" => {
                if let Some(id) = iter.next() {
                    snapshot_id = Some(id.clone());
                } else {
                    let _ = writeln!(io::stderr().lock(), "missing value for --snapshot-id");
                    return ExitCode::from(2);
                }
            }
            _ => {}
        }
    }

    let mut out = io::stdout().lock();
    let res = run_rollback(
        sys,
        RollbackOptions {
            snapshot_id,
            dry_run,
        },
        |event| {
            if json {
                let _ = write_json_line(&mut out, &RpcMessage::Event { id: None, event });
            } else {
                print_human_event(&mut out, &event);
            }
        },
    );

    emit_result(&mut out, res, json, |r, w| {
        writeln!(
            w,
            "Rollback (snapshot #{}, dry_run={}): {}",
            r.snapshot_id, r.dry_run, r.message
        )
    })
}

fn cmd_check_now(sys: &dyn SystemBoundary, json_mode: bool) -> ExitCode {
    let mut out = io::stdout().lock();
    emit_result(&mut out, trigger_check_now(sys), json_mode, |r, w| {
        writeln!(w, "Triggered {} (non-blocking).", r.unit)
    })
}

fn cmd_install_now(sys: &dyn SystemBoundary, json_mode: bool) -> ExitCode {
    let mut out = io::stdout().lock();
    emit_result(&mut out, trigger_install_now(sys), json_mode, |r, w| {
        writeln!(w, "Triggered {} (non-blocking).", r.unit)
    })
}

fn cmd_arm(sys: &dyn SystemBoundary, flags: &[String], json_mode: bool) -> ExitCode {
    let mut then: Option<ArmedAction> = None;
    let mut at: u64 = 0;
    let mut right_now = false;
    let mut iter = flags.iter();
    while let Some(f) = iter.next() {
        match f.as_str() {
            "--then" => {
                let Some(v) = iter.next() else {
                    let _ = writeln!(
                        io::stderr().lock(),
                        "raye-update-rs: arm --then restart|shutdown [--at TIME] [--now]"
                    );
                    return ExitCode::from(2);
                };
                then = match v.as_str() {
                    "restart" => Some(ArmedAction::Restart),
                    "shutdown" => Some(ArmedAction::Shutdown),
                    _ => {
                        let _ = writeln!(
                            io::stderr().lock(),
                            "raye-update-rs: arm --then restart|shutdown [--at TIME] [--now]"
                        );
                        return ExitCode::from(2);
                    }
                };
            }
            "--at" => {
                let Some(v) = iter.next() else {
                    return ExitCode::from(2);
                };
                if let Ok(parsed) = v.parse::<u64>() {
                    at = parsed;
                } else {
                    return ExitCode::from(2);
                }
            }
            "--now" => {
                right_now = true;
            }
            _ => {
                return ExitCode::from(2);
            }
        }
    }
    let Some(action) = then else {
        let _ = writeln!(
            io::stderr().lock(),
            "raye-update-rs: arm --then restart|shutdown [--at TIME] [--now]"
        );
        return ExitCode::from(2);
    };
    let mut out = io::stdout().lock();
    emit_result(
        &mut out,
        arm_offline_with_options(sys, action, at, right_now),
        json_mode,
        |s, w| writeln!(w, "Armed offline update (phase={:?}).", s.phase),
    )
}

fn cmd_disarm(sys: &dyn SystemBoundary, json_mode: bool) -> ExitCode {
    let mut out = io::stdout().lock();
    emit_result(&mut out, disarm_offline(sys), json_mode, |s, w| {
        writeln!(w, "Disarmed offline update (phase={:?}).", s.phase)
    })
}

fn cmd_pause(sys: &dyn SystemBoundary, flags: &[String], json_mode: bool) -> ExitCode {
    let weeks = flags
        .first()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let mut out = io::stdout().lock();
    emit_result(&mut out, pause_updates(sys, weeks), json_mode, |s, w| {
        writeln!(w, "Paused updates until {}.", s.paused_until)
    })
}

fn cmd_resume(sys: &dyn SystemBoundary, json_mode: bool) -> ExitCode {
    let mut out = io::stdout().lock();
    emit_result(&mut out, resume_updates(sys), json_mode, |s, w| {
        writeln!(w, "Resumed updates (phase={:?}).", s.phase)
    })
}

fn cmd_active_hours(sys: &dyn SystemBoundary, flags: &[String], json_mode: bool) -> ExitCode {
    let start = flags.first().and_then(|s| s.parse::<u8>().ok()).unwrap_or(99);
    let end = flags.get(1).and_then(|s| s.parse::<u8>().ok()).unwrap_or(99);
    let mut out = io::stdout().lock();
    emit_result(&mut out, set_active_hours(sys, start, end), json_mode, |s, w| {
        writeln!(
            w,
            "Active hours set to {}:00-{}:00.",
            s.active_hours.start, s.active_hours.end
        )
    })
}

fn cmd_auto_restart(sys: &dyn SystemBoundary, flags: &[String], json_mode: bool) -> ExitCode {
    let enabled = match flags.first().map(String::as_str) {
        Some("on") => true,
        Some("off") => false,
        _ => return ExitCode::from(2),
    };
    let mut out = io::stdout().lock();
    emit_result(&mut out, set_auto_restart(sys, enabled), json_mode, |s, w| {
        writeln!(w, "Auto-restart set to {}.", s.auto_restart)
    })
}

fn cmd_channel(sys: &dyn SystemBoundary, flags: &[String], json_mode: bool) -> ExitCode {
    let mut out = io::stdout().lock();
    if flags.is_empty() || flags.first().map(String::as_str) == Some("status") {
        let ch = current_channel(sys);
        if json_mode {
            let _ = write_json_line(
                &mut out,
                &RpcMessage::Response {
                    id: None,
                    response: RpcResponse::Ok {
                        data: serde_json::json!({"channel": ch.as_str(), "suite": ch.primary_suite()}),
                    },
                },
            );
        } else {
            let _ = writeln!(out, "Channel: {} (suite: {})", ch.as_str(), ch.primary_suite());
        }
        return ExitCode::SUCCESS;
    }
    if flags.first().map(String::as_str) == Some("set") {
        let Some(raw) = flags.get(1) else {
            return ExitCode::from(2);
        };
        let res = UpdateChannel::parse_selectable(raw).and_then(|ch| set_channel(sys, ch));
        return emit_result(&mut out, res, json_mode, |before, w| {
            writeln!(w, "Channel updated: {} -> {raw}.", before.as_str())
        });
    }
    ExitCode::from(2)
}

fn cmd_archive_check(sys: &dyn SystemBoundary, flags: &[String]) -> ExitCode {
    let mut source: Option<&str> = None;
    let mut mirrors: Option<&str> = None;
    let mut iter = flags.iter();
    while let Some(f) = iter.next() {
        match f.as_str() {
            "--source" => source = iter.next().map(String::as_str),
            "--mirrors" => mirrors = iter.next().map(String::as_str),
            _ => {}
        }
    }
    let release = env::var("RAYE_RELEASE").is_ok_and(|v| !v.is_empty() && v != "0");
    let report = run_archive_check(sys, source, mirrors, None, release);
    let mut out = io::stdout().lock();
    if let Ok(pretty) = serde_json::to_string_pretty(&report) {
        let _ = writeln!(out, "{pretty}");
    }
    if report.problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn emit_result<T, F>(
    out: &mut impl Write,
    res: raye_update_core::error::Result<T>,
    json_mode: bool,
    human_fmt: F,
) -> ExitCode
where
    T: serde::Serialize,
    F: FnOnce(&T, &mut dyn Write) -> io::Result<()>,
{
    match res {
        Ok(val) => {
            if json_mode {
                if let Ok(data) = serde_json::to_value(&val) {
                    let _ = write_json_line(
                        out,
                        &RpcMessage::Response {
                            id: None,
                            response: RpcResponse::Ok { data },
                        },
                    );
                }
            } else {
                let _ = human_fmt(&val, out);
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            if json_mode {
                let code = err.code();
                let _ = write_json_line(
                    out,
                    &RpcMessage::Response {
                        id: None,
                        response: RpcResponse::Error {
                            error: RpcErrorBody {
                                code: code.as_str().to_owned(),
                                message: err.to_string(),
                                recoverable: code.is_recoverable(),
                            },
                        },
                    },
                );
            } else {
                let _ = writeln!(io::stderr().lock(), "raye-update-rs: {err}");
            }
            ExitCode::from(err.exit_code())
        }
    }
}

fn print_human_event(out: &mut impl Write, event: &EngineEvent) {
    match event {
        EngineEvent::Phase {
            phase,
            percent,
            message,
        } => {
            let _ = writeln!(out, "[{phase:?} {percent}%] {message}");
        }
        EngineEvent::Package {
            source,
            name,
            state,
            percent,
        } => {
            let _ = writeln!(out, "  [{source}] {name}: {state:?} ({percent}%)");
        }
        EngineEvent::Snapshot {
            stage,
            provider,
            snapshot_id,
            ok,
        } => {
            let id = snapshot_id.as_deref().unwrap_or("none");
            let _ = writeln!(out, "  [snapshot:{provider}] {stage:?} id={id} ok={ok}");
        }
        EngineEvent::WaitingForLock {
            attempt,
            max_attempts,
            wait_ms,
            lock_path,
            ..
        } => {
            let _ = writeln!(
                out,
                "  [waiting_for_lock {attempt}/{max_attempts}] {lock_path} (retry in {wait_ms}ms)"
            );
        }
        EngineEvent::Warning { code, message } => {
            let _ = writeln!(out, "  [warning:{code}] {message}");
        }
    }
}

fn write_usage<W: Write>(w: &mut W) -> io::Result<()> {
    writeln!(
        w,
        "raye-update-rs [--dry-run] [--json] <command> [options]\n\
         \n\
         Primary commands:\n\
           check [--no-flatpak] [--no-firmware] [--auto]    Check APT, Flatpak (default on), and firmware\n\
           apply|upgrade [--mode live|offline|all] [--include-flatpak]  Apply updates (Flatpak opt-in)\n\
           status | paused                                  Show current state.json summary or pause status\n\
           repair                                           Heal interrupted dpkg/APT state safely\n\
           rollback [--snapshot-id ID] [--dry-run]          Prepare Snapper rollback to pre-update snapshot\n\
           serve                                            Run NDJSON IPC loop on stdin/stdout\n\
         \n\
         Admin & compatibility commands:\n\
           check-now | install-now                          Trigger non-blocking systemd update units\n\
           arm --then restart|shutdown [--at TIME] [--now]  Arm offline start-up update\n\
           disarm | pause <1..5> | resume | active-hours <S> <E> | auto-restart on|off\n\
           channel [status|set <stable|public-beta|beta|dev>]\n\
           archive-check [--source FILE] [--mirrors FILE]\n\
           diagnostic"
    )
}
