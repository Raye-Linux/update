use std::error::Error;
use std::io::Cursor;

use raye_update_cli::{DaemonSession, RpcMessage, RpcResponse, MAX_IPC_LINE_BYTES};
use raye_update_sys::fake::FakeSystem;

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
