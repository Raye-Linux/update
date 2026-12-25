use std::collections::BTreeMap;

use raye_update_core::error::Result;
use raye_update_core::preflight::{DpkgLockState, PreflightReport};

/// Argv-only command specification (never invokes a shell).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

impl CommandSpec {
    #[must_use]
    pub fn new(program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
            env: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(key.into(), value.into());
        self
    }

    /// Standard non-interactive APT environment matching `src/raye_update.py`.
    #[must_use]
    pub fn with_apt_env(self) -> Self {
        self.with_env("DEBIAN_FRONTEND", "noninteractive")
            .with_env("APT_LISTCHANGES_FRONTEND", "none")
            .with_env("NEEDRESTART_SUSPEND", "1")
            .with_env("LC_ALL", "C.UTF-8")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    #[must_use]
    pub const fn success(&self) -> bool {
        matches!(self.exit_code, Some(0))
    }

    #[must_use]
    pub fn combined(&self) -> String {
        if self.stderr.is_empty() {
            self.stdout.clone()
        } else if self.stdout.is_empty() {
            self.stderr.clone()
        } else {
            format!("{}\n{}", self.stdout, self.stderr)
        }
    }
}

/// Pluggable pre/post update snapshot hook (Btrfs/Snapper restore points).
pub trait SnapshotHook: std::fmt::Debug + Send + Sync {
    fn provider_name(&self) -> &'static str;

    /// Creates a pre-update restore point and returns its snapshot ID if available.
    fn create_pre(&self, description: &str) -> Result<Option<String>>;

    /// Creates a matching post-update restore point paired with `pre_id`.
    fn create_post(&self, pre_id: &str, description: &str) -> Result<Option<String>>;

    /// Reads the last recorded pre-update snapshot ID (e.g. `/var/lib/raye-update/restore-point`).
    fn read_last_pre_snapshot(&self) -> Result<Option<String>>;

    /// Prepares or triggers rollback to `snapshot_id` (dry-run reports planned command only).
    fn prepare_rollback(&self, snapshot_id: &str, dry_run: bool) -> Result<String>;
}

/// Abstract OS/hardware boundary isolating all side effects from update logic.
pub trait SystemBoundary: std::fmt::Debug + Send + Sync {
    /// Current UNIX timestamp in seconds (UTC).
    fn now_unix(&self) -> u64;

    /// Current local hour (0..=23) for active-hours evaluation.
    fn local_hour(&self) -> u8;

    /// Whether the current process has root privileges (`euid == 0`).
    fn is_root(&self) -> bool;

    /// Whether Polkit `pkexec` is available on the host for privilege escalation.
    fn pkexec_available(&self) -> bool;

    /// Whether `pkexec` started this process for another account.
    fn started_by_pkexec(&self) -> bool;

    /// Collects host preflight status (disk space, power/battery, metered, game mode, dpkg lock).
    fn probe_preflight(&self) -> Result<PreflightReport>;

    /// Non-blocking probe of dpkg and APT list locks.
    fn check_dpkg_lock(&self) -> DpkgLockState;

    /// Returns the first currently held lock path (`/var/lib/dpkg/lock-frontend`,
    /// `/var/lib/dpkg/lock`, or `/var/lib/apt/lists/lock`), or `None` when all are free.
    fn held_lock_path(&self) -> Option<String>;

    /// Bounded sleep used for lock-contention backoff (deterministic no-op in `FakeSystem`).
    fn sleep_ms(&self, ms: u64);

    /// Checks whether `/var/lib/dpkg/updates` contains unfinished journal entries.
    fn dpkg_journal_dirty(&self) -> bool;

    /// Executes a command and returns its output even on non-zero exit code.
    fn run_command_status(&self, spec: &CommandSpec) -> Result<CommandOutput>;

    /// Executes a command, streaming stdout/stderr lines in real time to `on_line`.
    fn run_command_streaming(
        &self,
        spec: &CommandSpec,
        on_line: &mut dyn FnMut(&str),
    ) -> Result<CommandOutput>;

    /// Reads a UTF-8 file with an upper byte bound.
    fn read_to_string_bounded(&self, path: &str, max_bytes: usize) -> Result<String>;

    /// Atomically writes a file (`tmp` + `chmod` + `rename`).
    fn write_file_atomic(&self, path: &str, content: &[u8], mode: u32) -> Result<()>;

    /// Removes a file or symlink if present (missing file is `Ok(())`).
    fn remove_file_if_exists(&self, path: &str) -> Result<()>;

    /// Creates or replaces a symlink (used for `/system-update` offline arming).
    fn create_symlink(&self, target: &str, link_path: &str) -> Result<()>;

    /// Reads symlink target if `link_path` is a symlink.
    fn read_symlink(&self, link_path: &str) -> Option<String>;

    /// Checks whether a path exists.
    fn path_exists(&self, path: &str) -> bool;

    /// Computes lowercase hex SHA-256 of a file (for firmware cabinet verification).
    fn sha256_file(&self, path: &str) -> Result<String>;

    /// Returns the active snapshot hook implementation (Snapper on Linux, fake in tests).
    fn snapshot_hook(&self) -> &dyn SnapshotHook;
}
