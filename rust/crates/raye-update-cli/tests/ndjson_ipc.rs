use std::error::Error;
use std::io::Cursor;
use std::process::Command;

use raye_update_cli::{DaemonSession, RpcMessage, RpcResponse, MAX_IPC_LINE_BYTES};
use raye_update_engine::events::EngineEvent;
use raye_update_engine::store::OFFLINE_LINK_PATH;
use raye_update_sys::fake::FakeSystem;
use raye_update_sys::traits::SystemBoundary;

#[test]
fn ndjson_serve_handles_check_apply_malformed_oversized_and_cancel() -> Result<(), Box<dyn Error>> {
    let sys = FakeSystem::realistic_raye_fixture();
    let mut session = DaemonSession::new(&sys);

    let oversized = format!("{}\n", "x".repeat(MAX_IPC_LINE_BYTES + 64));
    let script = format!(
        "{{\"id\":\"1\",\"cmd\":\"check\"}}\n\
         {{\"id\":\"2\",\"cmd\":\"apply\",\"mode\":\"live\"}}\n\
         {{broken-json}}\n\
         {oversized}\
         {{\"id\":\"3\",\"cmd\":\"cancel\"}}\n\
         {{\"id\":\"4\",\"cmd\":\"check\"}}\n"
    );

    let mut out = Vec::new();
    session.serve_streams(Cursor::new(script), &mut out)?;

    let text = String::from_utf8_lossy(&out);
    let messages: Vec<RpcMessage> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<RpcMessage>(l).ok())
        .collect();

    // Response 1: check succeeded with flatpakPending present.
    let check_data = messages
        .iter()
        .find_map(|m| match m {
            RpcMessage::Response {
                id: Some(id),
                response: RpcResponse::Ok { data },
            } if id == "1" => Some(data),
            _ => None,
        })
        .ok_or("expected Ok check response for id=1")?;
    assert_eq!(
        check_data
            .get("flatpakPending")
            .and_then(|v| v.as_array())
            .map(Vec::len),
        Some(1)
    );

    // Response 2: apply live succeeded with appliedFlatpak == 0 (opt-in default!).
    let apply_data = messages
        .iter()
        .find_map(|m| match m {
            RpcMessage::Response {
                id: Some(id),
                response: RpcResponse::Ok { data },
            } if id == "2" => Some(data),
            _ => None,
        })
        .ok_or("expected Ok apply response for id=2")?;
    assert_eq!(
        apply_data.get("appliedApt").and_then(|v| v.as_u64()),
        Some(2)
    );
    assert_eq!(
        apply_data.get("appliedFlatpak").and_then(|v| v.as_u64()),
        Some(0)
    );

    // Malformed JSON and oversized line produced explicit structured errors without panicking.
    assert!(messages.iter().any(|m| {
        matches!(
            m,
            RpcMessage::Response {
                response: RpcResponse::Error { error },
                ..
            } if error.code == "invalid-json"
        )
    }));
    assert!(messages.iter().any(|m| {
        matches!(
            m,
            RpcMessage::Response {
                response: RpcResponse::Error { error },
                ..
            } if error.code == "ipc-line-too-large"
        )
    }));

    // After cancel (id=3), id=4 returned cancelled cleanly!
    assert!(messages.iter().any(|m| {
        matches!(
            m,
            RpcMessage::Response {
                id: Some(id),
                response: RpcResponse::Error { error }
            } if id == "4" && error.code == "cancelled"
        )
    }));

    // Rollback over NDJSON IPC uses the last pre-update snapshot from apply (id=100)!
    let mut rb_out = Vec::new();
    let mut rb_session = DaemonSession::new(&sys);
    rb_session.serve_streams(
        Cursor::new("{\"id\":\"5\",\"cmd\":\"rollback\",\"dryRun\":true}\n"),
        &mut rb_out,
    )?;
    let rb_text = String::from_utf8_lossy(&rb_out);
    assert!(rb_text.contains("\"snapshotId\":\"100\""));
    assert!(rb_text.contains("\"stage\":\"rollback\""));

    Ok(())
}

#[test]
fn cli_binary_e2e_archive_check_check_upgrade_and_rollback_dry_run() -> Result<(), Box<dyn Error>> {
    let bin = env!("CARGO_BIN_EXE_raye-update-rs");

    // 1) archive-check --dry-run
    let archive_out = Command::new(bin)
        .args(["archive-check", "--dry-run"])
        .output()?;
    assert!(
        archive_out.status.success(),
        "archive-check failed: {}",
        String::from_utf8_lossy(&archive_out.stderr)
    );
    let archive_json: serde_json::Value = serde_json::from_slice(&archive_out.stdout)?;
    assert_eq!(
        archive_json
            .get("problems")
            .and_then(|v| v.as_array())
            .map(Vec::len),
        Some(0)
    );
    assert_eq!(
        archive_json
            .get("pinned")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str()),
        Some("EA7369D4C3A310B2DF3DFC16D3AA2E625DDE161E")
    );

    // 2) check --dry-run --json (flags accepted after subcommand)
    let check_out = Command::new(bin)
        .args(["check", "--dry-run", "--json"])
        .output()?;
    assert!(
        check_out.status.success(),
        "check failed: {}",
        String::from_utf8_lossy(&check_out.stderr)
    );
    let check_msgs: Vec<RpcMessage> = String::from_utf8_lossy(&check_out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<RpcMessage>(l).ok())
        .collect();
    assert!(check_msgs
        .iter()
        .any(|m| matches!(m, RpcMessage::Event { .. })));
    let check_resp = check_msgs
        .iter()
        .find_map(|m| match m {
            RpcMessage::Response {
                response: RpcResponse::Ok { data },
                ..
            } => Some(data),
            _ => None,
        })
        .ok_or("expected Ok response from check --dry-run --json")?;
    assert_eq!(
        check_resp
            .get("flatpakPending")
            .and_then(|v| v.as_array())
            .map(Vec::len),
        Some(1)
    );

    // 3) upgrade --dry-run --json (standalone alias for apply — succeeds cleanly even on fresh idle fixture)
    let upgrade_out = Command::new(bin)
        .args(["upgrade", "--dry-run", "--json", "--mode", "live"])
        .output()?;
    assert!(
        upgrade_out.status.success(),
        "upgrade failed: {}",
        String::from_utf8_lossy(&upgrade_out.stderr)
    );
    let upgrade_msgs: Vec<RpcMessage> = String::from_utf8_lossy(&upgrade_out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<RpcMessage>(l).ok())
        .collect();
    assert!(upgrade_msgs.iter().any(|m| matches!(
        m,
        RpcMessage::Response {
            response: RpcResponse::Ok { data },
            ..
        } if data.get("appliedFlatpak").and_then(|v| v.as_u64()) == Some(0)
    )));

    // 4) Piped real binary `serve --dry-run`: check -> upgrade (live) -> rollback (dryRun)
    let mut serve_child = Command::new(bin)
        .args(["serve", "--dry-run"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = serve_child.stdin.take() {
        use std::io::Write as _;
        writeln!(stdin, "{{\"id\":\"s1\",\"cmd\":\"check\"}}")?;
        writeln!(stdin, "{{\"id\":\"s2\",\"cmd\":\"upgrade\",\"mode\":\"live\"}}")?;
        writeln!(stdin, "{{\"id\":\"s3\",\"cmd\":\"rollback\",\"dryRun\":true}}")?;
    }
    let serve_out = serve_child.wait_with_output()?;
    assert!(
        serve_out.status.success(),
        "serve failed: {}",
        String::from_utf8_lossy(&serve_out.stderr)
    );
    let serve_msgs: Vec<RpcMessage> = String::from_utf8_lossy(&serve_out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<RpcMessage>(l).ok())
        .collect();
    assert!(serve_msgs.iter().any(|m| matches!(
        m,
        RpcMessage::Event {
            id: Some(id),
            event: EngineEvent::Snapshot { .. },
        } if id == "s2"
    )));
    assert!(serve_msgs.iter().any(|m| matches!(
        m,
        RpcMessage::Response {
            id: Some(id),
            response: RpcResponse::Ok { data },
        } if id == "s2"
            && data.get("appliedApt").and_then(|v| v.as_u64()) == Some(2)
            && data.get("appliedFlatpak").and_then(|v| v.as_u64()) == Some(0)
    )));
    assert!(serve_msgs.iter().any(|m| matches!(
        m,
        RpcMessage::Response {
            id: Some(id),
            response: RpcResponse::Ok { data },
        } if id == "s3"
            && data.get("snapshotId").and_then(|v| v.as_str()) == Some("100")
            && data.get("dryRun").and_then(|v| v.as_bool()) == Some(true)
    )));

    // 5) rollback --dry-run --json --snapshot-id 100 (standalone CLI)
    let rollback_out = Command::new(bin)
        .args([
            "rollback",
            "--dry-run",
            "--json",
            "--snapshot-id",
            "100",
        ])
        .output()?;
    assert!(
        rollback_out.status.success(),
        "rollback failed: {}",
        String::from_utf8_lossy(&rollback_out.stderr)
    );
    let rollback_text = String::from_utf8_lossy(&rollback_out.stdout);
    assert!(rollback_text.contains("\"snapshotId\":\"100\""));
    assert!(rollback_text.contains("\"dryRun\":true"));

    // 5) paused --dry-run exits 10 (NOT_PAUSED) when not paused
    let paused_out = Command::new(bin).args(["paused", "--dry-run"]).output()?;
    assert_eq!(paused_out.status.code(), Some(10));

    Ok(())
}

#[test]
fn ndjson_serve_streams_waiting_for_lock_and_elevation_errors() -> Result<(), Box<dyn Error>> {
    // 1) waiting_for_lock streaming events followed by lock recovery on check
    let sys_lock = FakeSystem::realistic_raye_fixture();
    sys_lock.set_transient_lock("/var/lib/dpkg/lock-frontend", Some(2))?;
    let mut session = DaemonSession::new(&sys_lock);
    let mut lock_out = Vec::new();
    session.serve_streams(
        Cursor::new("{\"id\":\"lock-1\",\"cmd\":\"check\"}\n"),
        &mut lock_out,
    )?;
    let lock_msgs: Vec<RpcMessage> = String::from_utf8_lossy(&lock_out)
        .lines()
        .filter_map(|l| serde_json::from_str::<RpcMessage>(l).ok())
        .collect();
    let wait_events = lock_msgs
        .iter()
        .filter(|m| {
            matches!(
                m,
                RpcMessage::Event {
                    id: Some(id),
                    event: EngineEvent::WaitingForLock { lock_path, .. },
                } if id == "lock-1" && lock_path == "/var/lib/dpkg/lock-frontend"
            )
        })
        .count();
    assert_eq!(wait_events, 2, "expected 2 waiting_for_lock events");
    assert!(lock_msgs.iter().any(|m| {
        matches!(
            m,
            RpcMessage::Response {
                id: Some(id),
                response: RpcResponse::Ok { .. },
            } if id == "lock-1"
        )
    }));

    // 2) elevation_denied when unprivileged with pkexec present
    let sys_denied = FakeSystem::realistic_raye_fixture();
    sys_denied.set_is_root(false)?;
    sys_denied.set_pkexec_available(true)?;
    let mut denied_session = DaemonSession::new(&sys_denied);
    let mut denied_out = Vec::new();
    denied_session.serve_streams(
        Cursor::new("{\"id\":\"elev-1\",\"cmd\":\"upgrade\",\"mode\":\"live\"}\n"),
        &mut denied_out,
    )?;
    let denied_msgs: Vec<RpcMessage> = String::from_utf8_lossy(&denied_out)
        .lines()
        .filter_map(|l| serde_json::from_str::<RpcMessage>(l).ok())
        .collect();
    assert!(denied_msgs.iter().any(|m| {
        matches!(
            m,
            RpcMessage::Response {
                id: Some(id),
                response: RpcResponse::Error { error },
            } if id == "elev-1" && error.code == "elevation_denied" && error.recoverable
        )
    }));

    // 3) elevation_unavailable when unprivileged without pkexec
    let sys_unavail = FakeSystem::realistic_raye_fixture();
    sys_unavail.set_is_root(false)?;
    sys_unavail.set_pkexec_available(false)?;
    let mut unavail_session = DaemonSession::new(&sys_unavail);
    let mut unavail_out = Vec::new();
    unavail_session.serve_streams(
        Cursor::new("{\"id\":\"elev-2\",\"cmd\":\"repair\"}\n"),
        &mut unavail_out,
    )?;
    let unavail_msgs: Vec<RpcMessage> = String::from_utf8_lossy(&unavail_out)
        .lines()
        .filter_map(|l| serde_json::from_str::<RpcMessage>(l).ok())
        .collect();
    assert!(unavail_msgs.iter().any(|m| {
        matches!(
            m,
            RpcMessage::Response {
                id: Some(id),
                response: RpcResponse::Error { error },
            } if id == "elev-2" && error.code == "elevation_unavailable"
        )
    }));

    Ok(())
}

#[test]
fn cli_and_serve_legacy_wrapper_contracts_status_arm_check_now_install_now(
) -> Result<(), Box<dyn Error>> {
    let bin = env!("CARGO_BIN_EXE_raye-update-rs");

    // 1) Bare `status --dry-run` emits raw schema v2 + v1 compat JSON (not wrapped in RPC envelope)
    let status_out = Command::new(bin).args(["status", "--dry-run"]).output()?;
    assert!(status_out.status.success());
    let status_json: serde_json::Value = serde_json::from_slice(&status_out.stdout)?;
    assert_eq!(status_json.get("version").and_then(|v| v.as_u64()), Some(2));
    assert_eq!(
        status_json.get("phase").and_then(|v| v.as_str()),
        Some("idle")
    );
    assert_eq!(
        status_json.get("state").and_then(|v| v.as_str()),
        Some("idle")
    );
    assert!(status_json.get("armed").is_some_and(serde_json::Value::is_null));
    assert!(status_json.get("error").is_some_and(serde_json::Value::is_null));
    assert!(status_json.get("lastInstall").is_some_and(serde_json::Value::is_null));
    assert!(status_json.get("activeHours").is_some_and(serde_json::Value::is_object));
    assert!(status_json.get("type").is_none(), "bare status must emit raw state JSON");

    // 2) `arm` exit code 3 when nothing is downloaded
    let arm_empty = Command::new(bin)
        .args(["arm", "--dry-run", "--then", "restart"])
        .output()?;
    assert_eq!(arm_empty.status.code(), Some(3));

    // 3) `arm` exit code 2 on bad arguments (missing --then, invalid --then, --at + --now)
    for bad_args in [
        vec!["arm", "--dry-run"],
        vec!["arm", "--dry-run", "--then", "reboot"],
        vec!["arm", "--dry-run", "--then", "restart", "--at", "2000", "--now"],
        vec!["arm", "--dry-run", "--then", "restart", "--extra"],
    ] {
        let out = Command::new(bin).args(&bad_args).output()?;
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit 2 for {bad_args:?}"
        );
    }

    // 4) `check-now --dry-run` and `install-now --dry-run` succeed cleanly (CLI & --json)
    let check_now_out = Command::new(bin)
        .args(["check-now", "--dry-run", "--json"])
        .output()?;
    assert!(check_now_out.status.success());
    let check_now_text = String::from_utf8_lossy(&check_now_out.stdout);
    assert!(check_now_text.contains("\"unit\":\"raye-update.service\""));

    let install_now_out = Command::new(bin)
        .args(["install-now", "--dry-run", "--json"])
        .output()?;
    assert!(install_now_out.status.success());
    let install_now_text = String::from_utf8_lossy(&install_now_out.stdout);
    assert!(install_now_text.contains("\"unit\":\"raye-update-live@now.service\""));

    // 5) NDJSON `serve` session: check -> arm --now, check-now, install-now, and exit-4 conflict
    let sys = FakeSystem::realistic_raye_fixture();
    let mut session = DaemonSession::new(&sys);
    let mut out = Vec::new();
    session.serve_streams(
        Cursor::new(
            "{\"id\":\"1\",\"cmd\":\"check\"}\n\
             {\"id\":\"2\",\"cmd\":\"arm\",\"then\":\"shutdown\",\"now\":true}\n\
             {\"id\":\"3\",\"cmd\":\"check-now\"}\n\
             {\"id\":\"4\",\"cmd\":\"install-now\"}\n",
        ),
        &mut out,
    )?;
    let msgs: Vec<RpcMessage> = String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|l| serde_json::from_str::<RpcMessage>(l).ok())
        .collect();
    assert!(msgs.iter().any(|m| matches!(
        m,
        RpcMessage::Response {
            id: Some(id),
            response: RpcResponse::Ok { data },
        } if id == "2" && data.get("phase").and_then(|v| v.as_str()) == Some("armed")
    )));
    assert!(msgs.iter().any(|m| matches!(
        m,
        RpcMessage::Response {
            id: Some(id),
            response: RpcResponse::Ok { data },
        } if id == "3" && data.get("unit").and_then(|v| v.as_str()) == Some("raye-update.service")
    )));
    assert!(msgs.iter().any(|m| matches!(
        m,
        RpcMessage::Response {
            id: Some(id),
            response: RpcResponse::Ok { data },
        } if id == "4" && data.get("unit").and_then(|v| v.as_str()) == Some("raye-update-live@now.service")
    )));

    let cmds = sys.recorded_commands()?;
    assert!(cmds
        .iter()
        .any(|c| c.program == "systemctl" && c.args == ["--no-block", "reboot"]));

    // 6) Another tool owns /system-update -> structured busy error in serve
    let sys_conflict = FakeSystem::realistic_raye_fixture();
    let mut c_session = DaemonSession::new(&sys_conflict);
    let mut c_out = Vec::new();
    c_session.serve_streams(Cursor::new("{\"id\":\"c1\",\"cmd\":\"check\"}\n"), &mut c_out)?;
    sys_conflict.create_symlink("/var/lib/PackageKit/prepared-update", OFFLINE_LINK_PATH)?;
    c_out.clear();
    c_session.serve_streams(
        Cursor::new("{\"id\":\"c2\",\"cmd\":\"arm\",\"then\":\"restart\"}\n"),
        &mut c_out,
    )?;
    let c_msgs: Vec<RpcMessage> = String::from_utf8_lossy(&c_out)
        .lines()
        .filter_map(|l| serde_json::from_str::<RpcMessage>(l).ok())
        .collect();
    assert!(c_msgs.iter().any(|m| matches!(
        m,
        RpcMessage::Response {
            id: Some(id),
            response: RpcResponse::Error { error },
        } if id == "c2" && error.code == "busy"
    )));

    Ok(())
}
