use std::collections::BTreeSet;

use crate::state::{PackageKind, PendingPackage, Phase, StoreAppEntry, UpdateState};

pub const MIN_BATTERY_PERCENT: u8 = 40;
pub const WEEK_SECS: u64 = 7 * 24 * 3600;
pub const MAX_PAUSE_WEEKS: u64 = 5;
pub const MAX_ACTIVE_HOURS_SPAN: u8 = 18;
pub const MAX_SCHEDULE_SECS: u64 = 7 * 24 * 3600;
pub const MAX_OFFLINE_ATTEMPTS: u32 = 3;
pub const SPARE_DISK_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB

/// Core Raye & desktop packages that NO repair or upgrade may ever remove.
pub const PROTECTED_PACKAGES: &[&str] = &[
    "raye-desktop",
    "raye-system",
    "raye-release",
    "raye-archive-keyring",
    "raye-settings",
    "raye-store",
    "raye-update",
    "raye-theme",
    "raye-shell",
    "raye-style",
    "raye-files",
    "raye-first-run",
    "raye-polkit-agent",
    "raye-account",
    "plasma-desktop",
    "plasma-workspace",
    "plasma-session-wayland",
    "kwin-wayland",
    "sddm",
    "xwayland",
    "systemd",
    "sudo",
    "apt",
    "dpkg",
    "network-manager",
    "pipewire",
    "grub-efi-amd64-signed",
    "shim-signed",
];

/// Strip multi-arch qualifier (`foo:amd64` -> `foo`).
#[must_use]
pub fn base_package_name(name: &str) -> &str {
    name.split(':').next().unwrap_or(name)
}

#[must_use]
pub fn is_protected_package(name: &str) -> bool {
    let base = base_package_name(name);
    PROTECTED_PACKAGES.contains(&base)
}

/// Packages that mutate Secure Boot / TPM PCR 7 chain when installed.
#[must_use]
pub fn is_boot_chain_package(name: &str) -> bool {
    let base = base_package_name(name);
    matches!(
        base,
        "shim-signed" | "grub-efi-amd64-signed" | "grub-efi-arm64-signed" | "secureboot-db"
    )
}

/// Packages requiring a full reboot even after an offline start-up install.
#[must_use]
pub fn needs_real_restart_after_offline(name: &str) -> bool {
    let base = base_package_name(name);
    base.starts_with("linux-image")
        || base.starts_with("linux-modules")
        || base.starts_with("linux-signed")
        || base.starts_with("raye-kernel")
        || base == "shim-signed"
        || base.starts_with("grub-efi-amd64")
        || base.starts_with("grub-efi-arm64")
        || base.starts_with("nvidia-")
        || base.starts_with("libnvidia-")
        || base.ends_with("-dkms")
}

/// Packages that MUST wait for the next restart rather than installing live in use.
///
/// Mirrors `OFFLINE_PACKAGES` in `src/raye_update.py`, explicitly keeping `grub-theme-*`
/// and `qml6-module-org-raye-*` live-installable.
#[must_use]
pub fn is_offline_package(name: &str) -> bool {
    let b = base_package_name(name);

    // Explicit Raye live exceptions:
    if b.starts_with("grub-theme-") || b.starts_with("qml6-module-org-raye-") {
        return false;
    }

    const EXACT: &[&str] = &[
        "intel-microcode",
        "amd64-microcode",
        "libc6",
        "libc6-i386",
        "libc-bin",
        "systemd",
        "systemd-sysv",
        "libsystemd0",
        "libsystemd-shared",
        "udev",
        "libudev1",
        "kio",
        "kio6",
        "breeze",
        "xwayland",
        "milou",
        "libinput10",
        "raye-theme",
        "raye-shell",
        "raye-style",
        "xdg-desktop-portal-raye",
    ];
    if EXACT.contains(&b) {
        return true;
    }

    const PREFIXES: &[&str] = &[
        "linux-image",
        "linux-modules",
        "linux-signed",
        "linux-generic",
        "linux-lowlatency",
        "linux-virtual",
        "linux-firmware",
        "shim-",
        "grub-",
        "grub2-",
        "nvidia-",
        "libnvidia-",
        "firmware-",
        "dbus",
        "libdbus-1",
        "libqt6",
        "qt6-",
        "qml6-module-",
        "libkf6",
        "kf6-",
        "kded6",
        "kglobalacceld",
        "kactivitymanagerd",
        "plasma-",
        "libplasma",
        "kwin",
        "libkwin",
        "kscreen",
        "libkscreen",
        "kscreenlocker",
        "libkdecorations",
        "layer-shell-qt",
        "powerdevil",
        "polkit-kde",
        "xdg-desktop-portal-kde",
        "kde-style-",
        "sddm",
        "mesa-",
        "libgl1-mesa",
        "libegl-mesa",
        "libglx-mesa",
        "libgbm1",
        "libgallium",
        "libdrm",
        "libtaskmanager",
        "libnotificationmanager",
        "libkworkspace",
        "libklookandfeel",
        "libkmpris",
        "libbatterycontrol",
        "libklipper",
        "libkpipewire",
        "liblayershellqt",
        "libkwayland",
        "libpowerdevil",
        "libkglobalacceld",
        "libksysguard",
        "libksgrd",
        "libprocesscore",
        "libprocessui",
    ];

    b.ends_with("-dkms") || PREFIXES.iter().any(|p| b.starts_with(p))
}

/// Source packages whose binary outputs always install offline (`OFFLINE_SOURCES`).
#[must_use]
pub fn is_offline_source(source: &str) -> bool {
    const EXACT: &[&str] = &[
        "glibc",
        "systemd",
        "dbus",
        "mesa",
        "libdrm",
        "libinput",
        "libplasma",
        "kwin",
        "kpipewire",
        "layer-shell-qt",
        "kwayland",
        "powerdevil",
        "libksysguard",
        "milou",
        "kglobalacceld",
        "kdecoration",
        "kscreenlocker",
        "kscreen",
        "libkscreen",
        "kactivitymanagerd",
        "breeze",
        "polkit-kde-agent-1",
        "xdg-desktop-portal-kde",
    ];
    EXACT.contains(&source)
        || source.starts_with("qt6-")
        || source.starts_with("kf6-")
        || source.starts_with("plasma-")
}

/// Classifies a package into Raye's 5 UI categories (`kernel`, `driver`, `security`, `app`, `system`).
#[must_use]
pub fn classify_package(name: &str, origin: &str) -> PackageKind {
    let b = base_package_name(name);
    if b.starts_with("linux-image")
        || b.starts_with("linux-headers")
        || b.starts_with("linux-modules")
        || b.starts_with("linux-signed")
    {
        return PackageKind::Kernel;
    }
    if b.starts_with("nvidia-")
        || b.starts_with("libnvidia-")
        || b.ends_with("-dkms")
        || b.starts_with("firmware-")
        || b == "linux-firmware"
        || b == "intel-microcode"
        || b == "amd64-microcode"
    {
        return PackageKind::Driver;
    }
    let lower_origin = origin.to_ascii_lowercase();
    if lower_origin.contains("-security") {
        return PackageKind::Security;
    }
    if !lower_origin.is_empty()
        && !lower_origin.contains("ubuntu")
        && !lower_origin.contains("raye")
        && !lower_origin.contains("debian")
    {
        return PackageKind::App;
    }
    PackageKind::System
}

/// Firefox from Mozilla's repo stays a system update rather than being handed to Store.
#[must_use]
pub fn is_system_browser_app(name: &str, origin: &str) -> bool {
    let b = base_package_name(name);
    let is_ff = b == "firefox" || b.starts_with("firefox-l10n-") || b.starts_with("firefox-locale-");
    is_ff && origin.to_ascii_lowercase().contains("mozilla")
}

/// Whether `pkg` belongs to Raye Store rather than Raye Update.
#[must_use]
pub fn is_store_app(pkg: &PendingPackage, store_owned: &BTreeSet<String>) -> bool {
    let base = base_package_name(&pkg.name);
    if store_owned.contains(base) {
        return true;
    }
    if pkg.kind != PackageKind::App {
        return false;
    }
    !is_system_browser_app(&pkg.name, &pkg.origin)
}

/// Splits pending updates into `(system_pending, store_apps)`.
#[must_use]
pub fn partition_store_apps(
    pending: Vec<PendingPackage>,
    store_owned: &BTreeSet<String>,
) -> (Vec<PendingPackage>, Vec<StoreAppEntry>) {
    let mut system = Vec::new();
    let mut store = Vec::new();
    for pkg in pending {
        if is_store_app(&pkg, store_owned) {
            store.push(StoreAppEntry {
                name: pkg.name,
                from: pkg.from,
                to: pkg.to,
                origin: pkg.origin,
            });
        } else {
            system.push(pkg);
        }
    }
    (system, store)
}

/// Extracts NVIDIA DKMS driver branch (`nvidia-dkms-620-open` -> `Some("620-open")`).
#[must_use]
pub fn nvidia_dkms_branch(name: &str) -> Option<&str> {
    let base = base_package_name(name);
    let rest = base.strip_prefix("nvidia-dkms-")?;
    if rest.is_empty() {
        return None;
    }
    let digits_end = rest
        .bytes()
        .take_while(u8::is_ascii_digit)
        .count();
    if digits_end == 0 {
        return None;
    }
    let tail = rest.get(digits_end..)?;
    if matches!(tail, "" | "-server" | "-open" | "-server-open") {
        Some(rest)
    } else {
        None
    }
}

/// Checks if a package name is a Raye Clang-built kernel image (`linux-image-7.3.8-raye`).
#[must_use]
pub fn is_raye_kernel_image(name: &str) -> bool {
    let b = base_package_name(name);
    b.starts_with("linux-image-") && b.ends_with("-raye")
}

/// Validates active hours span (`0..=23`, end excluded, at most 18h, may wrap midnight).
#[must_use]
pub const fn valid_active_hours(start: u8, end: u8) -> bool {
    if start > 23 || end > 23 || start == end {
        return false;
    }
    let span = if end > start {
        end - start
    } else {
        24 - start + end
    };
    span <= MAX_ACTIVE_HOURS_SPAN
}

/// Whether `hour` (0..=23) falls inside `[start, end)` (supporting midnight wrap).
#[must_use]
pub const fn in_active_hours(hour: u8, start: u8, end: u8) -> bool {
    if start < end {
        hour >= start && hour < end
    } else {
        hour >= start || hour < end
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartTrigger {
    Scheduled,
    AutoOutsideActiveHours,
}

/// Determines whether `restart-due` should initiate an offline-update reboot now.
#[must_use]
pub fn restart_decision(
    state: &UpdateState,
    now: u64,
    local_hour: u8,
    gaming: bool,
    on_ac: bool,
) -> Option<RestartTrigger> {
    if gaming || !state.needs_restart || state.ready_id.is_empty() {
        return None;
    }
    if let Some(ref armed) = state.armed {
        if armed.at > 0 && now >= armed.at {
            return Some(RestartTrigger::Scheduled);
        }
    }
    if state.auto_restart
        && on_ac
        && matches!(state.phase, Phase::Ready | Phase::Armed)
        && !in_active_hours(local_hour, state.active_hours.start, state.active_hours.end)
    {
        return Some(RestartTrigger::AutoOutsideActiveHours);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_package_rules_honor_raye_exceptions() {
        assert!(is_offline_package("plasma-desktop"));
        assert!(is_offline_package("linux-image-7.3.8-raye"));
        assert!(is_offline_package("raye-shell"));
        assert!(is_offline_package("grub-efi-amd64-signed"));
        assert!(is_offline_package("qml6-module-qtquick"));
        // Raye explicit live exceptions:
        assert!(!is_offline_package("grub-theme-raye"));
        assert!(!is_offline_package("qml6-module-org-raye-account"));
        assert!(!is_offline_package("raye-settings"));
        assert!(!is_offline_package("raye-polkit-agent"));
    }

    #[test]
    fn store_app_partitioning_keeps_mozilla_firefox_as_system() {
        let owned: BTreeSet<String> = ["discord".to_owned()].into_iter().collect();
        let pending = vec![
            PendingPackage {
                name: "firefox".to_owned(),
                from: "140.0".to_owned(),
                to: "141.0".to_owned(),
                origin: "packages.mozilla.org".to_owned(),
                kind: PackageKind::App,
                restart: false,
                state: None,
            },
            PendingPackage {
                name: "code".to_owned(),
                from: "1.90".to_owned(),
                to: "1.91".to_owned(),
                origin: "packages.microsoft.com".to_owned(),
                kind: PackageKind::App,
                restart: false,
                state: None,
            },
            PendingPackage {
                name: "discord".to_owned(),
                from: "0.0.50".to_owned(),
                to: "0.0.51".to_owned(),
                origin: "Ubuntu".to_owned(),
                kind: PackageKind::System,
                restart: false,
                state: None,
            },
        ];
        let (sys, store) = partition_store_apps(pending, &owned);
        assert_eq!(sys.len(), 1);
        assert_eq!(sys.first().map(|p| p.name.as_str()), Some("firefox"));
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn nvidia_dkms_branch_and_active_hours_wrap() {
        assert_eq!(nvidia_dkms_branch("nvidia-dkms-570-open"), Some("570-open"));
        assert_eq!(nvidia_dkms_branch("nvidia-dkms-550"), Some("550"));
        assert_eq!(nvidia_dkms_branch("nvidia-driver-550"), None);

        assert!(valid_active_hours(8, 17));
        assert!(valid_active_hours(20, 6)); // 10h across midnight
        assert!(!valid_active_hours(8, 8));
        assert!(!valid_active_hours(6, 2)); // 20h > 18h limit
        assert!(in_active_hours(23, 20, 6));
        assert!(in_active_hours(3, 20, 6));
        assert!(!in_active_hours(12, 20, 6));
    }
}
