use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use raye_update_core::error::{Result, UpdateError};
use raye_update_core::preflight::{DpkgLockState, PreflightReport};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::traits::{CommandOutput, CommandSpec, SnapshotHook, SystemBoundary};

const MAX_CMD_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const PACKAGE_LOCKS: [&str; 3] = [
    "/var/lib/dpkg/lock-frontend",
    "/var/lib/dpkg/lock",
    "/var/lib/apt/lists/lock",
];
const DPKG_UPDATES_DIR: &str = "/var/lib/dpkg/updates";
const GAME_FLAG_PATH: &str = "/run/raye/game-active";
const SNAPPER_CONFIG_PATH: &str = "/etc/snapper/configs/root";
const RESTORE_POINT_FILE: &str = "/var/lib/raye-update/restore-point";
const PKEXEC_PATH: &str = "/usr/bin/pkexec";

/// Btrfs / Snapper pre- and post-update snapshot hook matching `src/raye_update.py`.
#[derive(Debug, Default, Clone)]
pub struct SnapperHook;

impl SnapshotHook for SnapperHook {
    fn provider_name(&self) -> &'static str {
        "snapper"
    }

    fn create_pre(&self, description: &str) -> Result<Option<String>> {
        if !Path::new(SNAPPER_CONFIG_PATH).exists() {
            return Ok(None);
        }
        // Keep the original pre-snapshot if an earlier interrupted install already recorded one.
        if let Ok(existing) = fs::read_to_string(RESTORE_POINT_FILE) {
            let trimmed = existing.trim();
            if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
                return Ok(Some(trimmed.to_owned()));
            }
        }
        let output = Command::new("snapper")
            .args([
                "--no-dbus",
                "-c",
                "root",
                "create",
                "-t",
                "pre",
                "--print-number",
                "-d",
                description,
            ])
            .output()
            .map_err(|e| UpdateError::io("snapper", "spawn pre-snapshot", e.to_string()))?;

        if !output.status.success() {
            return Ok(None);
        }
        let id = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if id.is_empty() {
            return Ok(None);
        }
        if let Some(parent) = Path::new(RESTORE_POINT_FILE).parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(RESTORE_POINT_FILE, format!("{id}\n"));
        Ok(Some(id))
    }

    fn create_post(&self, pre_id: &str, description: &str) -> Result<Option<String>> {
        if !Path::new(SNAPPER_CONFIG_PATH).exists() || pre_id.is_empty() {
            return Ok(None);
        }
        let output = Command::new("snapper")
            .args([
                "--no-dbus",
                "-c",
                "root",
                "create",
                "-t",
                "post",
                "--pre-number",
                pre_id,
                "--print-number",
                "-d",
                description,
            ])
            .output()
            .map_err(|e| UpdateError::io("snapper", "spawn post-snapshot", e.to_string()))?;
        let _ = fs::remove_file(RESTORE_POINT_FILE);
        if !output.status.success() {
            return Ok(None);
        }
        let id = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        Ok((!id.is_empty()).then_some(id))
    }

    fn read_last_pre_snapshot(&self) -> Result<Option<String>> {
        match fs::read_to_string(RESTORE_POINT_FILE) {
            Ok(raw) => {
                let trimmed = raw.trim();
                if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
                    Ok(Some(trimmed.to_owned()))
                } else {
                    Ok(None)
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(UpdateError::io(RESTORE_POINT_FILE, "read", e.to_string())),
        }
    }

    fn prepare_rollback(&self, snapshot_id: &str, dry_run: bool) -> Result<String> {
        if snapshot_id.is_empty() || !snapshot_id.chars().all(|c| c.is_ascii_digit()) {
            return Err(UpdateError::validation(
                "snapshot_id",
                "snapshot ID must be a non-empty unsigned integer",
            ));
        }
        if dry_run {
            return Ok(format!(
                "dry-run: would run `snapper --no-dbus -c root rollback {snapshot_id}`"
            ));
        }
        if !Path::new(SNAPPER_CONFIG_PATH).exists() {
            return Err(UpdateError::Operation {
                code: raye_update_core::error::ErrorCode::RollbackUnavailable,
                detail: format!("Snapper config '{SNAPPER_CONFIG_PATH}' not found"),
            });
        }
        let output = Command::new("snapper")
            .args(["--no-dbus", "-c", "root", "rollback", snapshot_id])
            .output()
            .map_err(|e| UpdateError::Operation {
                code: raye_update_core::error::ErrorCode::RollbackFailed,
                detail: format!("failed to launch snapper rollback: {e}"),
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(UpdateError::Operation {
                code: raye_update_core::error::ErrorCode::RollbackFailed,
                detail: if stderr.is_empty() {
                    format!("snapper rollback {snapshot_id} exited with {:?}", output.status.code())
                } else {
                    stderr
                },
            });
        }
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        Ok(if stdout.is_empty() {
            format!("Prepared Btrfs rollback to Snapper snapshot #{snapshot_id}; reboot to boot into it")
        } else {
            stdout
        })
    }
}

/// Production Linux implementation of [`SystemBoundary`].
#[derive(Debug, Default, Clone)]
pub struct LinuxSystem {
    snapper: SnapperHook,
}

impl LinuxSystem {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            snapper: SnapperHook,
        }
    }

    fn free_bytes_for(&self, path: &str) -> u64 {
        let spec = CommandSpec::new("df", vec!["-PB1".to_owned(), path.to_owned()]);
        let Ok(out) = self.run_command_status(&spec) else {
            return 0;
        };
        if !out.success() {
            return 0;
        }
        out.stdout
            .lines()
            .nth(1)
            .and_then(|line| line.split_whitespace().nth(3))
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
    }

    fn detect_power_and_battery(&self) -> (Option<bool>, Option<u8>) {
        let Ok(entries) = fs::read_dir("/sys/class/power_supply") else {
            return (None, None);
        };
        let mut on_ac: Option<bool> = None;
        let mut min_battery: Option<u8> = None;

        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(kind) = fs::read_to_string(p.join("type")) else {
                continue;
            };
            match kind.trim() {
                "Mains" => {
                    if let Ok(online) = fs::read_to_string(p.join("online")) {
                        if online.trim() == "1" {
                            on_ac = Some(true);
                        } else if on_ac.is_none() {
                            on_ac = Some(false);
                        }
                    }
                }
                "Battery" => {
                    // Ignore peripheral/device batteries (scope == Device).
                    if let Ok(scope) = fs::read_to_string(p.join("scope")) {
                        if scope.trim().eq_ignore_ascii_case("Device") {
                            continue;
                        }
                    }
                    if let Ok(cap_str) = fs::read_to_string(p.join("capacity")) {
                        if let Ok(cap) = cap_str.trim().parse::<u8>() {
                            min_battery = Some(match min_battery {
                                Some(prev) => prev.min(cap),
                                None => cap,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        (on_ac, min_battery)
    }

    fn detect_metered_network(&self) -> bool {
        let spec = CommandSpec::new(
            "nmcli",
            vec![
                "-t".to_owned(),
                "-f".to_owned(),
                "GENERAL.METERED".to_owned(),
                "general".to_owned(),
            ],
        );
        self.run_command_status(&spec)
            .ok()
            .filter(CommandOutput::success)
            .is_some_and(|o| o.stdout.to_ascii_lowercase().contains("yes"))
    }

    fn detect_gaming(&self) -> bool {
        if Path::new(GAME_FLAG_PATH).exists() {
            return true;
        }
        if let Ok(entries) = fs::read_dir("/run/user") {
            for entry in entries.flatten() {
                if entry.path().join("raye-game-mode/active").exists() {
                    return true;
                }
            }
        }
        false
    }

    fn read_bounded<R: Read>(mut reader: R, max_bytes: usize) -> std::io::Result<String> {
        let mut buf = Vec::new();
        reader
            .by_ref()
            .take(u64::try_from(max_bytes).unwrap_or(u64::MAX))
            .read_to_end(&mut buf)?;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }
}

#[derive(Debug, Deserialize)]
struct LsLocksRoot {
    #[serde(default)]
    locks: Vec<LsLockEntry>,
}

#[derive(Debug, Deserialize)]
struct LsLockEntry {
    path: Option<String>,
}

impl SystemBoundary for LinuxSystem {
    fn now_unix(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    fn local_hour(&self) -> u8 {
        let secs = self.now_unix();
        u8::try_from((secs / 3600) % 24).unwrap_or(0)
    }

    fn is_root(&self) -> bool {
        // Read real/effective UID from /proc/self/status without unsafe libc::geteuid.
        if let Ok(status) = fs::read_to_string("/proc/self/status") {
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("Uid:") {
                    if let Some(euid) = rest.split_whitespace().nth(1) {
                        return euid == "0";
                    }
                }
            }
        }
        false
    }

    fn pkexec_available(&self) -> bool {
        Path::new(PKEXEC_PATH).exists()
    }

    fn started_by_pkexec(&self) -> bool {
        std::env::var_os("PKEXEC_UID").is_some()
    }

    fn probe_preflight(&self) -> Result<PreflightReport> {
        let (on_ac_power, battery_percent) = self.detect_power_and_battery();
        let mut report = PreflightReport {
            free_bytes_var_cache: self.free_bytes_for("/var/cache"),
            free_bytes_root: self.free_bytes_for("/"),
            on_ac_power,
            battery_percent,
            metered_network: self.detect_metered_network(),
            gaming_active: self.detect_gaming(),
            dpkg_lock: self.check_dpkg_lock(),
            warnings: Vec::new(),
        };
        report.populate_warnings();
        Ok(report)
    }

    fn check_dpkg_lock(&self) -> DpkgLockState {
        if self.held_lock_path().is_some() {
            DpkgLockState::Busy
        } else {
            DpkgLockState::Free
        }
    }

    fn held_lock_path(&self) -> Option<String> {
        let spec = CommandSpec::new(
            "lslocks",
            vec!["--json".to_owned(), "--output".to_owned(), "PATH".to_owned()],
        );
        let out = self.run_command_status(&spec).ok()?;
        if !out.success() {
            return None;
        }
        let parsed = serde_json::from_str::<LsLocksRoot>(&out.stdout).ok()?;
        for entry in parsed.locks {
            if let Some(path) = entry.path {
                if PACKAGE_LOCKS.contains(&path.as_str()) {
                    return Some(path);
                }
            }
        }
        None
    }

    fn sleep_ms(&self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }

    fn dpkg_journal_dirty(&self) -> bool {
        let Ok(entries) = fs::read_dir(DPKG_UPDATES_DIR) else {
            return false;
        };
        entries.flatten().any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| !name.starts_with("tmp"))
        })
    }

    fn run_command_status(&self, spec: &CommandSpec) -> Result<CommandOutput> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .envs(&spec.env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| UpdateError::CommandFailed {
            program: spec.program.clone(),
            exit_code: None,
            stderr: format!("spawn failed: {e}"),
        })?;

        let stdout = match child.stdout.take() {
            Some(s) => Self::read_bounded(s, MAX_CMD_OUTPUT_BYTES)
                .map_err(|e| UpdateError::io(&spec.program, "read stdout", e.to_string()))?,
            None => String::new(),
        };
        let stderr = match child.stderr.take() {
            Some(s) => Self::read_bounded(s, MAX_CMD_OUTPUT_BYTES)
                .map_err(|e| UpdateError::io(&spec.program, "read stderr", e.to_string()))?,
            None => String::new(),
        };

        let status = child.wait().map_err(|e| UpdateError::CommandFailed {
            program: spec.program.clone(),
            exit_code: None,
            stderr: format!("wait failed: {e}"),
        })?;

        Ok(CommandOutput {
            exit_code: status.code(),
            stdout,
            stderr,
        })
    }

    fn run_command_streaming(
        &self,
        spec: &CommandSpec,
        on_line: &mut dyn FnMut(&str),
    ) -> Result<CommandOutput> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .envs(&spec.env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| UpdateError::CommandFailed {
            program: spec.program.clone(),
            exit_code: None,
            stderr: format!("spawn failed: {e}"),
        })?;

        let mut stdout_acc = String::new();
        if let Some(stdout) = child.stdout.take() {
            let reader = BufReader::new(stdout);
            for line_res in reader.lines() {
                let line = line_res
                    .map_err(|e| UpdateError::io(&spec.program, "stream stdout", e.to_string()))?;
                on_line(&line);
                if stdout_acc.len() < MAX_CMD_OUTPUT_BYTES {
                    stdout_acc.push_str(&line);
                    stdout_acc.push('\n');
                }
            }
        }

        let stderr = match child.stderr.take() {
            Some(s) => Self::read_bounded(s, MAX_CMD_OUTPUT_BYTES)
                .map_err(|e| UpdateError::io(&spec.program, "read stderr", e.to_string()))?,
            None => String::new(),
        };

        let status = child.wait().map_err(|e| UpdateError::CommandFailed {
            program: spec.program.clone(),
            exit_code: None,
            stderr: format!("wait failed: {e}"),
        })?;

        Ok(CommandOutput {
            exit_code: status.code(),
            stdout: stdout_acc,
            stderr,
        })
    }

    fn read_to_string_bounded(&self, path: &str, max_bytes: usize) -> Result<String> {
        let file =
            File::open(path).map_err(|e| UpdateError::io(path, "open", e.to_string()))?;
        Self::read_bounded(file, max_bytes)
            .map_err(|e| UpdateError::io(path, "read bounded", e.to_string()))
    }

    fn write_file_atomic(&self, path: &str, content: &[u8], mode: u32) -> Result<()> {
        let target = Path::new(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| UpdateError::io(path, "create parent dirs", e.to_string()))?;
        }
        let tmp_path = format!("{path}.raye-new");
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(&tmp_path)
            .map_err(|e| UpdateError::io(&tmp_path, "open temp", e.to_string()))?;
        file.write_all(content)
            .map_err(|e| UpdateError::io(&tmp_path, "write", e.to_string()))?;
        file.sync_all()
            .map_err(|e| UpdateError::io(&tmp_path, "sync", e.to_string()))?;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(mode))
            .map_err(|e| UpdateError::io(&tmp_path, "chmod", e.to_string()))?;
        fs::rename(&tmp_path, target)
            .map_err(|e| UpdateError::io(path, "atomic rename", e.to_string()))?;
        Ok(())
    }

    fn remove_file_if_exists(&self, path: &str) -> Result<()> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(UpdateError::io(path, "remove", e.to_string())),
        }
    }

    fn create_symlink(&self, target: &str, link_path: &str) -> Result<()> {
        let _ = fs::remove_file(link_path);
        symlink(target, link_path)
            .map_err(|e| UpdateError::io(link_path, "symlink", e.to_string()))
    }

    fn read_symlink(&self, link_path: &str) -> Option<String> {
        fs::read_link(link_path)
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
    }

    fn path_exists(&self, path: &str) -> bool {
        Path::new(path).exists()
    }

    fn sha256_file(&self, path: &str) -> Result<String> {
        let mut file =
            File::open(path).map_err(|e| UpdateError::io(path, "open for sha256", e.to_string()))?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = file
                .read(&mut buf)
                .map_err(|e| UpdateError::io(path, "read for sha256", e.to_string()))?;
            if n == 0 {
                break;
            }
            if let Some(chunk) = buf.get(..n) {
                hasher.update(chunk);
            }
        }
        Ok(hex::encode(hasher.finalize()))
    }

    fn snapshot_hook(&self) -> &dyn SnapshotHook {
        &self.snapper
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_and_sha256_round_trip(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("state.json");
        let path_str = path.to_string_lossy().into_owned();
        let sys = LinuxSystem::new();
        sys.write_file_atomic(&path_str, b"{\"version\":2}", 0o644)?;
        assert_eq!(
            sys.read_to_string_bounded(&path_str, 64)?.as_str(),
            "{\"version\":2}"
        );
        let digest = sys.sha256_file(&path_str)?;
        assert_eq!(digest.len(), 64);
        Ok(())
    }
}
