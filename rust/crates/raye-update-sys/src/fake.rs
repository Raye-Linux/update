use std::collections::BTreeMap;
use std::sync::Mutex;

use raye_update_core::error::{Result, UpdateError};
use raye_update_core::preflight::{DpkgLockState, PreflightReport};
use sha2::{Digest, Sha256};

use crate::traits::{CommandOutput, CommandSpec, SnapshotHook, SystemBoundary};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct MockCommandRule {
    pub needle: String,
    pub output: CommandOutput,
}

#[derive(Debug)]
struct FakeSnapshotState {
    enabled: bool,
    next_id: u32,
    last_pre_id: Option<String>,
    created: Vec<(String, String)>,
    rollbacks: Vec<(String, bool)>,
}

/// Deterministic in-memory [`SnapshotHook`] simulating Btrfs/Snapper restore points.
#[derive(Debug)]
pub struct FakeSnapshotHook {
    state: Mutex<FakeSnapshotState>,
}

impl FakeSnapshotHook {
    #[must_use]
    pub fn new(enabled: bool) -> Self {
        Self {
            state: Mutex::new(FakeSnapshotState {
                enabled,
                next_id: 100,
                last_pre_id: None,
                created: Vec::new(),
                rollbacks: Vec::new(),
            }),
        }
    }

    pub fn created_snapshots(&self) -> Result<Vec<(String, String)>> {
        let st = self
            .state
            .lock()
            .map_err(|_| UpdateError::io("FakeSnapshotHook", "lock", "poisoned"))?;
        Ok(st.created.clone())
    }

    pub fn set_last_pre_snapshot(&self, id: Option<String>) -> Result<()> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| UpdateError::io("FakeSnapshotHook", "lock", "poisoned"))?;
        st.last_pre_id = id;
        Ok(())
    }

    pub fn recorded_rollbacks(&self) -> Result<Vec<(String, bool)>> {
        let st = self
            .state
            .lock()
            .map_err(|_| UpdateError::io("FakeSnapshotHook", "lock", "poisoned"))?;
        Ok(st.rollbacks.clone())
    }
}

impl SnapshotHook for FakeSnapshotHook {
    fn provider_name(&self) -> &'static str {
        "snapper"
    }

    fn create_pre(&self, description: &str) -> Result<Option<String>> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| UpdateError::io("FakeSnapshotHook", "lock", "poisoned"))?;
        if !st.enabled {
            return Ok(None);
        }
        let id = st.next_id.to_string();
        st.next_id = st.next_id.saturating_add(1);
        st.last_pre_id = Some(id.clone());
        st.created.push((format!("pre:{id}"), description.to_owned()));
        Ok(Some(id))
    }

    fn create_post(&self, pre_id: &str, description: &str) -> Result<Option<String>> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| UpdateError::io("FakeSnapshotHook", "lock", "poisoned"))?;
        if !st.enabled {
            return Ok(None);
        }
        let id = st.next_id.to_string();
        st.next_id = st.next_id.saturating_add(1);
        st.created
            .push((format!("post:{id}(pre={pre_id})"), description.to_owned()));
        Ok(Some(id))
    }

    fn read_last_pre_snapshot(&self) -> Result<Option<String>> {
        let st = self
            .state
            .lock()
            .map_err(|_| UpdateError::io("FakeSnapshotHook", "lock", "poisoned"))?;
        Ok(st.last_pre_id.clone())
    }

    fn prepare_rollback(&self, snapshot_id: &str, dry_run: bool) -> Result<String> {
        if snapshot_id.is_empty() || !snapshot_id.chars().all(|c| c.is_ascii_digit()) {
            return Err(UpdateError::validation(
                "snapshot_id",
                "snapshot ID must be a non-empty unsigned integer",
            ));
        }
        let mut st = self
            .state
            .lock()
            .map_err(|_| UpdateError::io("FakeSnapshotHook", "lock", "poisoned"))?;
        if !st.enabled {
            return Err(UpdateError::Operation {
                code: raye_update_core::error::ErrorCode::RollbackUnavailable,
                detail: "Snapper is not configured on this system".to_owned(),
            });
        }
        st.rollbacks.push((snapshot_id.to_owned(), dry_run));
        if dry_run {
            Ok(format!(
                "dry-run: would run `snapper --no-dbus -c root rollback {snapshot_id}`"
            ))
        } else {
            Ok(format!(
                "Prepared Btrfs rollback to Snapper snapshot #{snapshot_id}; reboot to apply"
            ))
        }
    }
}

#[derive(Debug)]
struct FakeState {
    now_unix: u64,
    local_hour: u8,
    is_root: bool,
    pkexec_available: bool,
    started_by_pkexec: bool,
    preflight: PreflightReport,
    held_lock_path: Option<String>,
    /// Number of `sleep_ms` retries after which `held_lock_path` automatically clears (None = stays held).
    release_lock_after_sleeps: Option<u32>,
    sleep_calls: u32,
    dpkg_journal_dirty: bool,
    files: BTreeMap<String, Vec<u8>>,
    symlinks: BTreeMap<String, String>,
    rules: Vec<MockCommandRule>,
    commands: Vec<RecordedCommand>,
}

/// Fault-injectable in-memory implementation of [`SystemBoundary`] for unit,
/// integration, and `--dry-run` testing without touching host APT/dpkg state.
#[derive(Debug)]
pub struct FakeSystem {
    state: Mutex<FakeState>,
    snapshots: FakeSnapshotHook,
}

impl FakeSystem {
    /// Realistic Raye Linux 3.0 dry-run fixture with mixed live + offline APT updates,
    /// a Store-managed app (`code`), a Flatpak update, and healthy AC/disk preflight.
    #[must_use]
    pub fn realistic_raye_fixture() -> Self {
        let mut files = BTreeMap::new();
        files.insert(
            "/etc/apt/sources.list.d/raye.sources".to_owned(),
            b"Types: deb\nURIs: mirror+file:/etc/apt/mirrors/raye.list\nSuites: resolute\nComponents: main\nSigned-By: /usr/share/keyrings/raye-archive-keyring.gpg\n"
                .to_vec(),
        );
        files.insert(
            "/etc/apt/mirrors/raye.list".to_owned(),
            b"https://dl.rayelinux.com/packages\n".to_vec(),
        );
        files.insert(
            "/usr/share/keyrings/raye-archive-keyring.gpg".to_owned(),
            b"mock-keyring".to_vec(),
        );
        files.insert(
            "/usr/share/raye-store/extras.json".to_owned(),
            br#"{"apps":[{"package":"discord"}]}"#.to_vec(),
        );

        let rules = vec![
            MockCommandRule {
                needle: "gpg --with-colons --show-keys".to_owned(),
                output: CommandOutput {
                    exit_code: Some(0),
                    stdout: "pub:-:4096:1:D3AA2E625DDE161E:1700000000:::-:::scESC::::::23::0:\n\
                             fpr:::::::::EA7369D4C3A310B2DF3DFC16D3AA2E625DDE161E:\n"
                        .to_owned(),
                    stderr: String::new(),
                },
            },
            MockCommandRule {
                needle: "systemctl --no-block reboot".to_owned(),
                output: CommandOutput {
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                },
            },
            MockCommandRule {
                needle: "systemctl start --no-block raye-update.service".to_owned(),
                output: CommandOutput {
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                },
            },
            MockCommandRule {
                needle: "systemctl start --no-block raye-update-live@now.service".to_owned(),
                output: CommandOutput {
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                },
            },
            MockCommandRule {
                needle: "apt-get indextargets".to_owned(),
                output: CommandOutput {
                    exit_code: Some(0),
                    stdout: "https://archive.ubuntu.com/ubuntu\nmirror+file:/etc/apt/mirrors/raye.list\n".to_owned(),
                    stderr: String::new(),
                },
            },
            MockCommandRule {
                needle: "apt-get -q -o DPkg::Lock::Timeout=120 -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold -o APT::Get::Never-Include-Phased-Updates=true update".to_owned(),
                output: CommandOutput {
                    exit_code: Some(0),
                    stdout: "Hit:1 https://archive.ubuntu.com/ubuntu resolute InRelease\nHit:2 mirror+file:/etc/apt/mirrors/raye.list resolute InRelease\n".to_owned(),
                    stderr: String::new(),
                },
            },
            MockCommandRule {
                needle: "-f install".to_owned(),
                output: CommandOutput {
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                },
            },
            MockCommandRule {
                needle: "--print-uris".to_owned(),
                output: CommandOutput {
                    exit_code: Some(0),
                    stdout: "'https://dl.rayelinux.com/raye-settings.deb' raye-settings_2.0.2_amd64.deb 4194304 SHA256:abc\n\
                             'https://dl.rayelinux.com/linux-image.deb' linux-image_7.3.8_amd64.deb 62914560 SHA256:def\n"
                        .to_owned(),
                    stderr: String::new(),
                },
            },
            MockCommandRule {
                needle: "apt-get -s".to_owned(),
                output: CommandOutput {
                    exit_code: Some(0),
                    stdout: "\
Inst raye-settings [2.0.1] (2.0.2 Raye:resolute [amd64])
Inst firefox [140.0] (141.0 packages.mozilla.org [amd64])
Inst code [1.90.0] (1.91.0 packages.microsoft.com [amd64])
Inst linux-image-7.3.8-raye (7.3.8-1 Raye:resolute [amd64])
"
                    .to_owned(),
                    stderr: String::new(),
                },
            },
            MockCommandRule {
                needle: "flatpak remote-ls --updates".to_owned(),
                output: CommandOutput {
                    exit_code: Some(0),
                    stdout: "org.gimp.GIMP\tGNU Image Manipulation Program\tstable\t3.0.2\tflathub\t128.0 MB\n"
                        .to_owned(),
                    stderr: String::new(),
                },
            },
            MockCommandRule {
                needle: "fwupdmgr get-updates --json".to_owned(),
                output: CommandOutput {
                    exit_code: Some(0),
                    stdout: r#"{"Devices":[]}"#.to_owned(),
                    stderr: String::new(),
                },
            },
            MockCommandRule {
                needle: "APT::Status-Fd=1".to_owned(),
                output: CommandOutput {
                    exit_code: Some(0),
                    stdout: "pmstatus:raye-settings:30.0:Unpacking raye-settings\n\
                             pmstatus:raye-settings:75.0:Configuring raye-settings\n\
                             pmstatus:raye-settings:100.0:Installed raye-settings\n"
                        .to_owned(),
                    stderr: String::new(),
                },
            },
        ];

        let mut preflight = PreflightReport {
            free_bytes_var_cache: 40 * 1024 * 1024 * 1024,
            free_bytes_root: 40 * 1024 * 1024 * 1024,
            on_ac_power: Some(true),
            battery_percent: Some(100),
            metered_network: false,
            gaming_active: false,
            dpkg_lock: DpkgLockState::Free,
            warnings: Vec::new(),
        };
        preflight.populate_warnings();

        Self {
            state: Mutex::new(FakeState {
                now_unix: 1_797_600_000,
                local_hour: 14,
                is_root: true,
                pkexec_available: true,
                started_by_pkexec: false,
                preflight,
                held_lock_path: None,
                release_lock_after_sleeps: None,
                sleep_calls: 0,
                dpkg_journal_dirty: false,
                files,
                symlinks: BTreeMap::new(),
                rules,
                commands: Vec::new(),
            }),
            snapshots: FakeSnapshotHook::new(true),
        }
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, FakeState>> {
        self.state
            .lock()
            .map_err(|_| UpdateError::io("FakeSystem", "lock", "internal mutex poisoned"))
    }

    /// Prepends a mock command rule (first matching rule wins).
    pub fn prepend_rule(&self, needle: impl Into<String>, output: CommandOutput) -> Result<()> {
        let mut st = self.lock()?;
        st.rules.insert(
            0,
            MockCommandRule {
                needle: needle.into(),
                output,
            },
        );
        Ok(())
    }

    pub fn set_dpkg_lock(&self, lock_state: DpkgLockState) -> Result<()> {
        let mut st = self.lock()?;
        st.preflight.dpkg_lock = lock_state;
        st.held_lock_path = match lock_state {
            DpkgLockState::Busy => Some("/var/lib/dpkg/lock-frontend".to_owned()),
            DpkgLockState::Free => None,
        };
        st.release_lock_after_sleeps = None;
        Ok(())
    }

    /// Simulates a specific APT/dpkg lock held for `release_after_sleeps` backoff cycles
    /// (`None` keeps it held until timeout).
    pub fn set_transient_lock(
        &self,
        lock_path: impl Into<String>,
        release_after_sleeps: Option<u32>,
    ) -> Result<()> {
        let mut st = self.lock()?;
        st.preflight.dpkg_lock = DpkgLockState::Busy;
        st.held_lock_path = Some(lock_path.into());
        st.release_lock_after_sleeps = release_after_sleeps;
        st.sleep_calls = 0;
        Ok(())
    }

    pub fn set_pkexec_available(&self, available: bool) -> Result<()> {
        let mut st = self.lock()?;
        st.pkexec_available = available;
        Ok(())
    }

    pub fn set_last_pre_snapshot(&self, id: Option<String>) -> Result<()> {
        self.snapshots.set_last_pre_snapshot(id)
    }

    pub fn recorded_rollbacks(&self) -> Result<Vec<(String, bool)>> {
        self.snapshots.recorded_rollbacks()
    }

    pub fn set_dpkg_journal_dirty(&self, dirty: bool) -> Result<()> {
        let mut st = self.lock()?;
        st.dpkg_journal_dirty = dirty;
        Ok(())
    }

    pub fn set_preflight(&self, report: PreflightReport) -> Result<()> {
        let mut st = self.lock()?;
        st.preflight = report;
        Ok(())
    }

    pub fn set_is_root(&self, is_root: bool) -> Result<()> {
        let mut st = self.lock()?;
        st.is_root = is_root;
        Ok(())
    }

    pub fn set_started_by_pkexec(&self, started: bool) -> Result<()> {
        let mut st = self.lock()?;
        st.started_by_pkexec = started;
        Ok(())
    }

    pub fn write_mock_file(&self, path: impl Into<String>, content: Vec<u8>) -> Result<()> {
        let mut st = self.lock()?;
        st.files.insert(path.into(), content);
        Ok(())
    }

    pub fn recorded_commands(&self) -> Result<Vec<RecordedCommand>> {
        let st = self.lock()?;
        Ok(st.commands.clone())
    }

    pub fn created_snapshots(&self) -> Result<Vec<(String, String)>> {
        self.snapshots.created_snapshots()
    }
}

impl SystemBoundary for FakeSystem {
    fn now_unix(&self) -> u64 {
        self.lock().map(|s| s.now_unix).unwrap_or(0)
    }

    fn local_hour(&self) -> u8 {
        self.lock().map(|s| s.local_hour).unwrap_or(0)
    }

    fn is_root(&self) -> bool {
        self.lock().map(|s| s.is_root).unwrap_or(false)
    }

    fn pkexec_available(&self) -> bool {
        self.lock().map(|s| s.pkexec_available).unwrap_or(false)
    }

    fn started_by_pkexec(&self) -> bool {
        self.lock().map(|s| s.started_by_pkexec).unwrap_or(true)
    }

    fn probe_preflight(&self) -> Result<PreflightReport> {
        let st = self.lock()?;
        Ok(st.preflight.clone())
    }

    fn check_dpkg_lock(&self) -> DpkgLockState {
        self.lock()
            .map(|s| {
                if s.held_lock_path.is_some() || s.preflight.dpkg_lock == DpkgLockState::Busy {
                    DpkgLockState::Busy
                } else {
                    DpkgLockState::Free
                }
            })
            .unwrap_or(DpkgLockState::Free)
    }

    fn held_lock_path(&self) -> Option<String> {
        let st = self.lock().ok()?;
        st.held_lock_path.clone().or_else(|| {
            (st.preflight.dpkg_lock == DpkgLockState::Busy)
                .then(|| "/var/lib/dpkg/lock-frontend".to_owned())
        })
    }

    fn sleep_ms(&self, _ms: u64) {
        if let Ok(mut st) = self.lock() {
            st.sleep_calls = st.sleep_calls.saturating_add(1);
            if let Some(limit) = st.release_lock_after_sleeps {
                if st.sleep_calls >= limit {
                    st.held_lock_path = None;
                    st.preflight.dpkg_lock = DpkgLockState::Free;
                    st.release_lock_after_sleeps = None;
                }
            }
        }
    }

    fn dpkg_journal_dirty(&self) -> bool {
        self.lock().map(|s| s.dpkg_journal_dirty).unwrap_or(false)
    }

    fn run_command_status(&self, spec: &CommandSpec) -> Result<CommandOutput> {
        let mut st = self.lock()?;
        let rendered = format!("{} {}", spec.program, spec.args.join(" "));
        st.commands.push(RecordedCommand {
            program: spec.program.clone(),
            args: spec.args.clone(),
            env: spec.env.clone(),
        });

        for rule in &st.rules {
            if rendered.contains(rule.needle.as_str()) {
                return Ok(rule.output.clone());
            }
        }

        Ok(CommandOutput {
            exit_code: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        })
    }

    fn run_command_streaming(
        &self,
        spec: &CommandSpec,
        on_line: &mut dyn FnMut(&str),
    ) -> Result<CommandOutput> {
        let out = self.run_command_status(spec)?;
        for line in out.stdout.lines() {
            on_line(line);
        }
        Ok(out)
    }

    fn read_to_string_bounded(&self, path: &str, max_bytes: usize) -> Result<String> {
        let st = self.lock()?;
        let bytes = st
            .files
            .get(path)
            .ok_or_else(|| UpdateError::io(path, "read", "not found"))?;
        let slice = bytes.get(..bytes.len().min(max_bytes)).unwrap_or(&[]);
        Ok(String::from_utf8_lossy(slice).into_owned())
    }

    fn write_file_atomic(&self, path: &str, content: &[u8], _mode: u32) -> Result<()> {
        let mut st = self.lock()?;
        st.files.insert(path.to_owned(), content.to_vec());
        Ok(())
    }

    fn remove_file_if_exists(&self, path: &str) -> Result<()> {
        let mut st = self.lock()?;
        st.files.remove(path);
        st.symlinks.remove(path);
        Ok(())
    }

    fn create_symlink(&self, target: &str, link_path: &str) -> Result<()> {
        let mut st = self.lock()?;
        st.symlinks.insert(link_path.to_owned(), target.to_owned());
        Ok(())
    }

    fn read_symlink(&self, link_path: &str) -> Option<String> {
        self.lock().ok()?.symlinks.get(link_path).cloned()
    }

    fn path_exists(&self, path: &str) -> bool {
        self.lock()
            .map(|st| st.files.contains_key(path) || st.symlinks.contains_key(path))
            .unwrap_or(false)
    }

    fn sha256_file(&self, path: &str) -> Result<String> {
        let st = self.lock()?;
        let bytes = st
            .files
            .get(path)
            .ok_or_else(|| UpdateError::io(path, "sha256", "not found"))?;
        Ok(hex::encode(Sha256::digest(bytes)))
    }

    fn snapshot_hook(&self) -> &dyn SnapshotHook {
        &self.snapshots
    }
}
