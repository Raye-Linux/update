//! Headless NDJSON IPC protocol and session handler for `raye-update-rs`.
//!
//! Used by `raye-settings`, `raye-store`, tray notifiers, and CLI `--json` mode.

use std::io::{BufRead, Write};

use raye_update_core::archive::{ArchiveCheckReport, UpdateChannel};
use raye_update_core::error::UpdateError;
use raye_update_core::state::{ArmedAction, CancellationToken, UpdateState};
use raye_update_engine::apply::{run_apply, ApplyMode, ApplyOptions, ApplyResult};
use raye_update_engine::check::{run_check, CheckOptions, CheckResult};
use raye_update_engine::events::EngineEvent;
use raye_update_engine::repair::{run_repair, RepairReport};
use raye_update_engine::rollback::{run_rollback, RollbackOptions, RollbackResult};
use raye_update_engine::schedule::{
    arm_offline_with_options, current_channel, disarm_offline, generate_diagnostic, pause_updates,
    resume_updates, run_archive_check, set_active_hours, set_auto_restart, set_channel,
    trigger_check_now, trigger_install_now, ServiceTriggerResult,
};
use raye_update_engine::store::load_state;
use raye_update_sys::traits::SystemBoundary;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Maximum single NDJSON IPC request line length (1 MiB).
pub const MAX_IPC_LINE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Deserialize)]
pub struct RequestEnvelope {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(flatten)]
    pub request: RpcRequest,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum RpcRequest {
    Status,
    Check {
        #[serde(default = "default_true", rename = "includeFlatpak")]
        include_flatpak: bool,
        #[serde(default = "default_true", rename = "includeFirmware")]
        include_firmware: bool,
        #[serde(default = "default_true", rename = "userRequested")]
        user_requested: bool,
    },
    #[serde(alias = "upgrade")]
    Apply {
        #[serde(default)]
        mode: ApplyMode,
        #[serde(default, rename = "includeFlatpak")]
        include_flatpak: bool,
        #[serde(default = "default_true", rename = "userRequested")]
        user_requested: bool,
    },
    Repair,
    Rollback {
        #[serde(default, rename = "snapshotId")]
        snapshot_id: Option<String>,
        #[serde(default, rename = "dryRun")]
        dry_run: bool,
    },
    Arm {
        then: ArmedAction,
        #[serde(default)]
        at: u64,
        #[serde(default)]
        now: bool,
    },
    Disarm,
    CheckNow,
    InstallNow,
    Pause {
        weeks: u64,
    },
    Resume,
    ActiveHours {
        start: u8,
        end: u8,
    },
    AutoRestart {
        enabled: bool,
    },
    ChannelStatus,
    ChannelSet {
        channel: String,
    },
    ArchiveCheck {
        #[serde(default)]
        release: bool,
    },
    Diagnostic,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcErrorBody {
    pub code: String,
    pub message: String,
    pub recoverable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum RpcResponse {
    Ok { data: Value },
    Error { error: RpcErrorBody },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum RpcMessage {
    Event {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        event: EngineEvent,
    },
    Response {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(flatten)]
        response: RpcResponse,
    },
}

/// Stateful NDJSON RPC session bound to a [`SystemBoundary`].
#[derive(Debug)]
pub struct DaemonSession<'a> {
    sys: &'a dyn SystemBoundary,
    cancel: CancellationToken,
}

impl<'a> DaemonSession<'a> {
    #[must_use]
    pub fn new(sys: &'a dyn SystemBoundary) -> Self {
        Self {
            sys,
            cancel: CancellationToken::new(),
        }
    }

    pub fn serve_streams<R: BufRead, W: Write>(
        &mut self,
        mut reader: R,
        mut writer: W,
    ) -> std::io::Result<()> {
        let mut buf = Vec::with_capacity(4096);
        loop {
            buf.clear();
            let bytes = read_line_bounded(&mut reader, &mut buf, MAX_IPC_LINE_BYTES)?;
            if bytes == 0 {
                break;
            }
            if bytes > MAX_IPC_LINE_BYTES {
                let msg = RpcMessage::Response {
                    id: None,
                    response: RpcResponse::Error {
                        error: RpcErrorBody {
                            code: "ipc-line-too-large".to_owned(),
                            message: format!("request exceeded {MAX_IPC_LINE_BYTES} bytes limit"),
                            recoverable: true,
                        },
                    },
                };
                write_json_line(&mut writer, &msg)?;
                continue;
            }

            let line = String::from_utf8_lossy(&buf);
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            match serde_json::from_str::<RequestEnvelope>(trimmed) {
                Ok(env) => self.handle_envelope(env, &mut writer)?,
                Err(err) => {
                    let msg = RpcMessage::Response {
                        id: None,
                        response: RpcResponse::Error {
                            error: RpcErrorBody {
                                code: "invalid-json".to_owned(),
                                message: err.to_string(),
                                recoverable: true,
                            },
                        },
                    };
                    write_json_line(&mut writer, &msg)?;
                }
            }
        }
        Ok(())
    }

    pub fn handle_envelope<W: Write>(
        &mut self,
        env: RequestEnvelope,
        writer: &mut W,
    ) -> std::io::Result<()> {
        let id = env.id;
        let mut write_err: Option<std::io::Error> = None;

        let response = match env.request {
            RpcRequest::Status => {
                let st = load_state(self.sys);
                match st.to_compat_json() {
                    Ok(data) => RpcResponse::Ok { data },
                    Err(e) => serialization_error(e),
                }
            }
            RpcRequest::Check {
                include_flatpak,
                include_firmware,
                user_requested,
            } => {
                let opts = CheckOptions {
                    include_flatpak,
                    include_firmware,
                    user_requested,
                };
                let res = run_check(self.sys, opts, &self.cancel, |event| {
                    if write_err.is_none() {
                        if let Err(e) = write_json_line(
                            writer,
                            &RpcMessage::Event {
                                id: id.clone(),
                                event,
                            },
                        ) {
                            write_err = Some(e);
                        }
                    }
                });
                to_rpc_response::<CheckResult>(res)
            }
            RpcRequest::Apply {
                mode,
                include_flatpak,
                user_requested,
            } => {
                let opts = ApplyOptions {
                    mode,
                    include_flatpak,
                    user_requested,
                };
                let res = run_apply(self.sys, opts, &self.cancel, |event| {
                    if write_err.is_none() {
                        if let Err(e) = write_json_line(
                            writer,
                            &RpcMessage::Event {
                                id: id.clone(),
                                event,
                            },
                        ) {
                            write_err = Some(e);
                        }
                    }
                });
                to_rpc_response::<ApplyResult>(res)
            }
            RpcRequest::Repair => {
                let res = run_repair(self.sys, |event| {
                    if write_err.is_none() {
                        if let Err(e) = write_json_line(
                            writer,
                            &RpcMessage::Event {
                                id: id.clone(),
                                event,
                            },
                        ) {
                            write_err = Some(e);
                        }
                    }
                });
                to_rpc_response::<RepairReport>(res)
            }
            RpcRequest::Rollback {
                snapshot_id,
                dry_run,
            } => {
                let opts = RollbackOptions {
                    snapshot_id,
                    dry_run,
                };
                let res = run_rollback(self.sys, opts, |event| {
                    if write_err.is_none() {
                        if let Err(e) = write_json_line(
                            writer,
                            &RpcMessage::Event {
                                id: id.clone(),
                                event,
                            },
                        ) {
                            write_err = Some(e);
                        }
                    }
                });
                to_rpc_response::<RollbackResult>(res)
            }
            RpcRequest::Arm { then, at, now } => {
                to_rpc_response::<UpdateState>(arm_offline_with_options(self.sys, then, at, now))
            }
            RpcRequest::Disarm => to_rpc_response::<UpdateState>(disarm_offline(self.sys)),
            RpcRequest::CheckNow => {
                to_rpc_response::<ServiceTriggerResult>(trigger_check_now(self.sys))
            }
            RpcRequest::InstallNow => {
                to_rpc_response::<ServiceTriggerResult>(trigger_install_now(self.sys))
            }
            RpcRequest::Pause { weeks } => {
                to_rpc_response::<UpdateState>(pause_updates(self.sys, weeks))
            }
            RpcRequest::Resume => to_rpc_response::<UpdateState>(resume_updates(self.sys)),
            RpcRequest::ActiveHours { start, end } => {
                to_rpc_response::<UpdateState>(set_active_hours(self.sys, start, end))
            }
            RpcRequest::AutoRestart { enabled } => {
                to_rpc_response::<UpdateState>(set_auto_restart(self.sys, enabled))
            }
            RpcRequest::ChannelStatus => {
                let ch = current_channel(self.sys);
                RpcResponse::Ok {
                    data: serde_json::json!({
                        "channel": ch.as_str(),
                        "suite": ch.primary_suite(),
                    }),
                }
            }
            RpcRequest::ChannelSet { channel } => match UpdateChannel::parse_selectable(&channel) {
                Ok(ch) => match set_channel(self.sys, ch) {
                    Ok(before) => RpcResponse::Ok {
                        data: serde_json::json!({
                            "before": before.as_str(),
                            "channel": ch.as_str(),
                        }),
                    },
                    Err(e) => update_error_response(&e),
                },
                Err(e) => update_error_response(&e),
            },
            RpcRequest::ArchiveCheck { release } => {
                let report: ArchiveCheckReport =
                    run_archive_check(self.sys, None, None, None, release);
                match serde_json::to_value(&report) {
                    Ok(data) => RpcResponse::Ok { data },
                    Err(e) => serialization_error(e),
                }
            }
            RpcRequest::Diagnostic => RpcResponse::Ok {
                data: serde_json::json!({ "diagnostic": generate_diagnostic(self.sys) }),
            },
            RpcRequest::Cancel => {
                self.cancel.cancel();
                RpcResponse::Ok {
                    data: serde_json::json!({ "cancelled": true }),
                }
            }
        };

        if let Some(e) = write_err {
            return Err(e);
        }
        write_json_line(writer, &RpcMessage::Response { id, response })
    }
}

fn to_rpc_response<T: Serialize>(res: raye_update_core::error::Result<T>) -> RpcResponse {
    match res {
        Ok(val) => match serde_json::to_value(&val) {
            Ok(data) => RpcResponse::Ok { data },
            Err(e) => serialization_error(e),
        },
        Err(err) => update_error_response(&err),
    }
}

fn update_error_response(err: &UpdateError) -> RpcResponse {
    let code = err.code();
    RpcResponse::Error {
        error: RpcErrorBody {
            code: code.as_str().to_owned(),
            message: err.to_string(),
            recoverable: code.is_recoverable(),
        },
    }
}

fn serialization_error(err: serde_json::Error) -> RpcResponse {
    RpcResponse::Error {
        error: RpcErrorBody {
            code: "serialization-error".to_owned(),
            message: err.to_string(),
            recoverable: false,
        },
    }
}

pub fn write_json_line<W: Write, T: Serialize>(writer: &mut W, value: &T) -> std::io::Result<()> {
    let line = serde_json::to_string(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    writer.write_all(line.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn read_line_bounded<R: BufRead>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<usize> {
    let mut total: usize = 0;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(total);
        }
        let newline_pos = available.iter().position(|&b| b == b'\n');
        let consume = match newline_pos {
            Some(pos) => pos.saturating_add(1),
            None => available.len(),
        };
        if out.len() <= max_bytes {
            let cap = max_bytes.saturating_add(1).saturating_sub(out.len());
            let copy_len = consume.min(cap);
            if let Some(chunk) = available.get(..copy_len) {
                out.extend_from_slice(chunk);
            }
        }
        reader.consume(consume);
        total = total.saturating_add(consume);
        if newline_pos.is_some() {
            return Ok(total);
        }
    }
}
