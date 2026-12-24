use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Canonical Raye Update error codes matching `docs/state.md` and `src/raye_update.py`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorCode {
    NoInternet,
    Server,
    NoSpace,
    Broken,
    InstallFailed,
    FirmwareFailed,
    Unknown,
    Interrupted,
    RepairFailed,
    PackageFailed,
    BootFull,
    Busy,
    Validation,
    Cancelled,
    #[serde(rename = "elevation_denied")]
    ElevationDenied,
    #[serde(rename = "elevation_unavailable")]
    ElevationUnavailable,
    #[serde(rename = "rollback_unavailable")]
    RollbackUnavailable,
    #[serde(rename = "rollback_failed")]
    RollbackFailed,
}

impl ErrorCode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoInternet => "no-internet",
            Self::Server => "server",
            Self::NoSpace => "no-space",
            Self::Broken => "broken",
            Self::InstallFailed => "install-failed",
            Self::FirmwareFailed => "firmware-failed",
            Self::Unknown => "unknown",
            Self::Interrupted => "interrupted",
            Self::RepairFailed => "repair-failed",
            Self::PackageFailed => "package-failed",
            Self::BootFull => "boot-full",
            Self::Busy => "busy",
            Self::Validation => "validation",
            Self::Cancelled => "cancelled",
            Self::ElevationDenied => "elevation_denied",
            Self::ElevationUnavailable => "elevation_unavailable",
            Self::RollbackUnavailable => "rollback_unavailable",
            Self::RollbackFailed => "rollback_failed",
        }
    }

    #[must_use]
    pub const fn is_recoverable(self) -> bool {
        matches!(
            self,
            Self::NoInternet
                | Self::Server
                | Self::Busy
                | Self::Interrupted
                | Self::Cancelled
                | Self::ElevationDenied
        )
    }
}

/// Exhaustive, non-panicking error type for the Raye Update backend.
#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("validation error on '{field}': {reason}")]
    Validation { field: String, reason: String },

    #[error("permission denied: {detail}")]
    PermissionDenied { detail: String },

    #[error("privilege elevation denied: {detail}")]
    ElevationDenied { detail: String },

    #[error("privilege elevation unavailable: {detail}")]
    ElevationUnavailable { detail: String },

    #[error("package manager is busy: {detail}")]
    LockBusy { detail: String },

    #[error("preflight check failed ({code:?}): {detail}")]
    Preflight { code: ErrorCode, detail: String },

    #[error("protected package guard aborted operation: would remove '{package}'")]
    ProtectedPackageRemoval { package: String },

    #[error("command '{program}' failed (exit {exit_code:?}): {stderr}")]
    CommandFailed {
        program: String,
        exit_code: Option<i32>,
        stderr: String,
    },

    #[error("I/O error during {operation} on '{path}': {detail}")]
    Io {
        path: String,
        operation: String,
        detail: String,
    },

    #[error("parse error in {context}: {detail}")]
    Parse { context: String, detail: String },

    #[error("update error ({code:?}): {detail}")]
    Operation { code: ErrorCode, detail: String },

    #[error("no updates are downloaded/ready to arm")]
    NothingToArm,

    #[error("another install is already set up for the next start ({existing})")]
    AnotherToolArmed { existing: String },

    #[error("operation cancelled")]
    Cancelled,
}

impl UpdateError {
    #[must_use]
    pub fn validation(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::Validation {
            field: field.into(),
            reason: reason.into(),
        }
    }

    #[must_use]
    pub fn io(
        path: impl Into<String>,
        operation: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self::Io {
            path: path.into(),
            operation: operation.into(),
            detail: detail.into(),
        }
    }

    #[must_use]
    pub fn parse(context: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::Parse {
            context: context.into(),
            detail: detail.into(),
        }
    }

    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Validation { .. } | Self::NothingToArm => ErrorCode::Validation,
            Self::PermissionDenied { .. } | Self::ElevationDenied { .. } => {
                ErrorCode::ElevationDenied
            }
            Self::ElevationUnavailable { .. } => ErrorCode::ElevationUnavailable,
            Self::LockBusy { .. } | Self::AnotherToolArmed { .. } => ErrorCode::Busy,
            Self::Preflight { code, .. } | Self::Operation { code, .. } => *code,
            Self::ProtectedPackageRemoval { .. } => ErrorCode::RepairFailed,
            Self::CommandFailed { .. } | Self::Io { .. } | Self::Parse { .. } => ErrorCode::Unknown,
            Self::Cancelled => ErrorCode::Cancelled,
        }
    }

    /// Stable CLI exit code preserving legacy `raye-update` wrapper contracts:
    /// - `2`: invalid arguments / validation
    /// - `3`: nothing downloaded to arm (`UpdateStatus::restartAndInstall`)
    /// - `4`: another tool already owns `/system-update` (`UpdateStatus::restartAndInstall`)
    /// - `1`: all other operational failures
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::Validation { .. } => 2,
            Self::NothingToArm => 3,
            Self::AnotherToolArmed { .. } => 4,
            _ => 1,
        }
    }
}

pub type Result<T> = std::result::Result<T, UpdateError>;
