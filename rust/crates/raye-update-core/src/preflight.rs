use serde::{Deserialize, Serialize};

use crate::error::{ErrorCode, Result, UpdateError};
use crate::policy::{MIN_BATTERY_PERCENT, SPARE_DISK_BYTES};
use crate::state::WaitReason;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DpkgLockState {
    Free,
    Busy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightWarning {
    pub code: String,
    pub message: String,
}

/// Point-in-time host preflight snapshot collected before check/download/apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightReport {
    pub free_bytes_var_cache: u64,
    pub free_bytes_root: u64,
    pub on_ac_power: Option<bool>,
    pub battery_percent: Option<u8>,
    pub metered_network: bool,
    pub gaming_active: bool,
    pub dpkg_lock: DpkgLockState,
    pub warnings: Vec<PreflightWarning>,
}

impl PreflightReport {
    /// Determines whether an automated run should defer due to host conditions.
    #[must_use]
    pub fn wait_reason(&self, user_requested: bool) -> WaitReason {
        if self.dpkg_lock == DpkgLockState::Busy {
            return WaitReason::Busy;
        }
        if !user_requested && self.gaming_active {
            return WaitReason::Game;
        }
        if !user_requested && self.metered_network {
            return WaitReason::Metered;
        }
        if self.is_low_battery() {
            return WaitReason::Battery;
        }
        WaitReason::None
    }

    #[must_use]
    pub fn is_low_battery(&self) -> bool {
        self.on_ac_power == Some(false)
            && self
                .battery_percent
                .is_some_and(|pct| pct < MIN_BATTERY_PERCENT)
    }

    /// Ensures sufficient disk space (`needed_bytes + SPARE_DISK_BYTES`) on both `/` and `/var/cache`.
    pub fn ensure_disk_space(&self, needed_bytes: u64) -> Result<()> {
        let required = needed_bytes.saturating_add(SPARE_DISK_BYTES);
        let available = self.free_bytes_var_cache.min(self.free_bytes_root);
        if available < required {
            return Err(UpdateError::Preflight {
                code: ErrorCode::NoSpace,
                detail: format!(
                    "need {} bytes free (including 1 GiB spare), only {} bytes available",
                    required, available
                ),
            });
        }
        Ok(())
    }

    /// Populates human-readable non-fatal preflight warnings (e.g. battery or metered network).
    pub fn populate_warnings(&mut self) {
        self.warnings.clear();
        if self.on_ac_power == Some(false) {
            if let Some(pct) = self.battery_percent {
                self.warnings.push(PreflightWarning {
                    code: if pct < MIN_BATTERY_PERCENT {
                        "low-battery".to_owned()
                    } else {
                        "on-battery".to_owned()
                    },
                    message: format!("Running on battery ({pct}%); connect AC power before major updates"),
                });
            }
        }
        if self.metered_network {
            self.warnings.push(PreflightWarning {
                code: "metered-network".to_owned(),
                message: "Active network connection is metered".to_owned(),
            });
        }
        if self.gaming_active {
            self.warnings.push(PreflightWarning {
                code: "game-active".to_owned(),
                message: "Raye Game Mode is active; background updates are deferred".to_owned(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preflight_distinguishes_auto_vs_user_requested_gating_and_space_check() {
        let mut pf = PreflightReport {
            free_bytes_var_cache: 5 * SPARE_DISK_BYTES,
            free_bytes_root: 5 * SPARE_DISK_BYTES,
            on_ac_power: Some(false),
            battery_percent: Some(35),
            metered_network: true,
            gaming_active: true,
            dpkg_lock: DpkgLockState::Free,
            warnings: Vec::new(),
        };
        pf.populate_warnings();
        assert_eq!(pf.wait_reason(false), WaitReason::Game);
        assert_eq!(pf.wait_reason(true), WaitReason::Battery);
        assert!(pf.ensure_disk_space(2 * SPARE_DISK_BYTES).is_ok());
        assert!(matches!(
            pf.ensure_disk_space(5 * SPARE_DISK_BYTES),
            Err(UpdateError::Preflight {
                code: ErrorCode::NoSpace,
                ..
            })
        ));
    }
}
