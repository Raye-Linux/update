use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ErrorCode;
use crate::policy::{
    base_package_name, classify_package, is_offline_package, is_protected_package,
};
use crate::state::{BrokenSource, FirmwareUpdate, PendingPackage, SourceProblem};

/// Parses `apt-get -s upgrade` lines of the form:
/// `Inst <name> [<from>] (<to> <origin> [<arch>])`
#[must_use]
pub fn parse_simulation(output: &str) -> Vec<PendingPackage> {
    let mut results = Vec::new();
    for line in output.lines() {
        let Some(rest) = line.strip_prefix("Inst ") else {
            continue;
        };
        let mut tokens = rest.splitn(2, ' ');
        let Some(name) = tokens.next() else {
            continue;
        };
        let Some(after_name) = tokens.next() else {
            continue;
        };

        let (from, after_from) = if let Some(inner) = after_name.strip_prefix('[') {
            if let Some((ver, tail)) = inner.split_once("] ") {
                (ver.to_owned(), tail)
            } else {
                continue;
            }
        } else {
            (String::new(), after_name)
        };

        let Some(paren_inner) = after_from.strip_prefix('(') else {
            continue;
        };
        let Some((inside, _)) = paren_inner.rsplit_once(')') else {
            continue;
        };
        let mut inside_parts = inside.splitn(2, ' ');
        let Some(to) = inside_parts.next() else {
            continue;
        };
        let raw_origin = inside_parts.next().unwrap_or("").trim();
        let origin = raw_origin
            .rsplit_once(" [")
            .map_or(raw_origin, |(prefix, _)| prefix.trim())
            .to_owned();

        let kind = classify_package(name, &origin);
        let restart = is_offline_package(name);
        results.push(PendingPackage {
            name: name.to_owned(),
            from,
            to: to.to_owned(),
            origin,
            kind,
            restart,
            state: None,
        });
    }
    results
}

/// Extracts all package names removed by an `apt-get -s` simulation (`Remv <name> ...`).
#[must_use]
pub fn parse_removals(output: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("Remv ") {
            if let Some(name) = rest.split_whitespace().next() {
                out.push(base_package_name(name).to_owned());
            }
        }
    }
    out
}

/// Returns the first protected package that an `apt-get -s` plan would remove, if any.
#[must_use]
pub fn first_protected_removal(sim_output: &str) -> Option<String> {
    parse_removals(sim_output)
        .into_iter()
        .find(|pkg| is_protected_package(pkg))
}

/// Sums total byte size from `apt-get --print-uris` lines (`'uri' filename size hash`).
#[must_use]
pub fn parse_print_uris_total_bytes(output: &str) -> u64 {
    let mut total: u64 = 0;
    for line in output.lines() {
        if !line.starts_with('\'') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let _uri = parts.next();
        let _filename = parts.next();
        if let Some(size_str) = parts.next() {
            if let Ok(bytes) = size_str.parse::<u64>() {
                total = total.saturating_add(bytes);
            }
        }
    }
    total
}

/// Structured event parsed from an `APT::Status-Fd` pipe line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AptStatusEvent {
    pub kind: AptStatusKind,
    pub item: String,
    pub percent: u8,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AptStatusKind {
    DlStatus,
    PmStatus,
    PmError,
    PmConffile,
}

#[must_use]
pub fn parse_status_fd_line(line: &str) -> Option<AptStatusEvent> {
    let mut parts = line.trim().splitn(4, ':');
    let kind_str = parts.next()?;
    let item = parts.next()?.to_owned();
    let pct_str = parts.next()?;
    let message = parts.next()?.to_owned();

    let kind = match kind_str {
        "dlstatus" => AptStatusKind::DlStatus,
        "pmstatus" => AptStatusKind::PmStatus,
        "pmerror" => AptStatusKind::PmError,
        "pmconffile" => AptStatusKind::PmConffile,
        _ => return None,
    };

    let pct_f = pct_str.parse::<f64>().ok()?;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let percent = pct_f.clamp(0.0, 100.0).round() as u8;

    Some(AptStatusEvent {
        kind,
        item,
        percent,
        message,
    })
}

/// Detects APT / dpkg lock contention messages.
#[must_use]
pub fn is_lock_error(text: &str) -> bool {
    text.contains("Could not get lock")
        || text.contains("Unable to acquire the dpkg frontend lock")
        || text.contains("is held by process")
        || text.contains("lock was locked by")
}

/// What ran out of room during an install or a repair: `BootFull` for the
/// small partition that starts the PC, `NoSpace` for the disk, with the line
/// that says it. The same rules as `what_is_full` of the Python service.
#[must_use]
pub fn what_is_full(text: &str) -> Option<(ErrorCode, String)> {
    let line = text.lines().find(|l| {
        l.contains("No space left on device") || l.contains("don't have enough free space")
    })?;
    let names = |start: &str| {
        ['\'', '"', ' ']
            .iter()
            .any(|mark| line.contains(&format!("{mark}{start}")))
    };
    // what compresses the initramfs names no file
    let names_a_file = line
        .split(['\'', '"', ' '])
        .skip(1)
        .any(|word| word.starts_with('/') && word.len() > 1);
    let in_the_initramfs = ["update-initramfs", "mkinitramfs", "dracut"]
        .iter()
        .any(|tool| text.contains(tool));
    // cat names the part of the initramfs it reads, not /boot where it writes
    let a_part_of_it = line.contains("/mkinitramfs-FW_") || line.contains("/mkinitramfs-OL_");
    let code = if names("/boot/")
        || a_part_of_it
        || (!names_a_file && in_the_initramfs)
    {
        ErrorCode::BootFull
    } else {
        ErrorCode::NoSpace
    };
    Some((code, line.trim().to_owned()))
}

/// Classifies APT / dpkg stderr into Raye's canonical [`ErrorCode`].
#[must_use]
pub fn classify_apt_error(text: &str) -> ErrorCode {
    if is_lock_error(text) {
        return ErrorCode::Busy;
    }
    if text.contains("dpkg was interrupted") || text.contains("dpkg --configure -a") {
        return ErrorCode::Interrupted;
    }
    if text.contains("No space left on device")
        || text.contains("You don't have enough free space")
    {
        return ErrorCode::NoSpace;
    }
    if text.contains("Temporary failure resolving")
        || text.contains("Could not resolve")
        || text.contains("Network is unreachable")
        || text.contains("Failed to connect")
    {
        return ErrorCode::NoInternet;
    }
    if text.contains("500  Internal Server Error")
        || text.contains("502  Bad Gateway")
        || text.contains("503  Service Unavailable")
        || text.contains("504  Gateway Timeout")
        || text.contains("Connection timed out")
    {
        return ErrorCode::Server;
    }
    if text.contains("Unmet dependencies")
        || text.contains("broken packages")
        || text.contains("Unable to correct problems")
    {
        return ErrorCode::Broken;
    }
    if text.contains("dpkg: error processing") {
        return ErrorCode::PackageFailed;
    }
    ErrorCode::Unknown
}

/// Extracts the failing package name from dpkg/apt error output if present.
#[must_use]
pub fn extract_failing_package(text: &str) -> Option<String> {
    for line in text.lines() {
        for prefix in [
            "dpkg: error processing package ",
            "dpkg: error processing archive ",
        ] {
            if let Some(rest) = line.strip_prefix(prefix) {
                if let Some(raw) = rest.split_whitespace().next() {
                    let filename = raw.rsplit('/').next().unwrap_or(raw);
                    let pkg = if filename.ends_with(".deb") {
                        filename.split('_').next().unwrap_or(filename)
                    } else {
                        base_package_name(filename)
                    };
                    if !pkg.is_empty() {
                        return Some(pkg.to_owned());
                    }
                }
            }
        }
        if let Some(rest) = line.strip_prefix("The package ") {
            if let Some((pkg, _)) = rest.split_once(" needs to be reinstalled") {
                return Some(base_package_name(pkg.trim()).to_owned());
            }
        }
    }
    None
}

/// Maps APT's repository failure reason (including all 5 libapt repo-refusal messages)
/// into [`SourceProblem`].
#[must_use]
pub fn classify_source_problem(reason: &str) -> SourceProblem {
    let lower = reason.to_ascii_lowercase();
    if lower.contains("is not signed")
        || lower.contains("is no longer signed")
        || lower.contains("weak security information")
        || lower.contains("gpg error")
        || lower.contains("no_pubkey")
        || lower.contains("bad signature")
    {
        return SourceProblem::Unsigned;
    }
    if lower.contains("does not have a release file")
        || lower.contains("no longer has a release file")
        || lower.contains("404 ")
        || lower.contains("not found")
    {
        return SourceProblem::Missing;
    }
    if lower.contains("is not valid")
        || lower.contains("is expired")
        || lower.contains("hash sum mismatch")
        || lower.contains("file has unexpected size")
    {
        return SourceProblem::Invalid;
    }
    if lower.contains("could not resolve")
        || lower.contains("temporary failure")
        || lower.contains("connection refused")
        || lower.contains("timed out")
        || lower.contains("network is unreachable")
        || lower.contains("failed to connect")
        || lower.contains("unable to connect")
    {
        return SourceProblem::Offline;
    }
    SourceProblem::Unknown
}

/// Parses `apt-get update` output to identify which configured repositories failed.
#[must_use]
pub fn parse_failed_sources(output: &str, configured_uris: &[String]) -> Vec<BrokenSource> {
    let mut seen = BTreeSet::new();
    let mut broken = Vec::new();

    for line in output.lines() {
        let Some(body) = line.strip_prefix("E: ").or_else(|| line.strip_prefix("W: ")) else {
            continue;
        };

        let extracted: Option<(String, SourceProblem)> =
            if let Some(rest) = body.strip_prefix("The repository '") {
                rest.split_once('\'').map(|(repo, reason)| {
                    let uri = repo.split_whitespace().next().unwrap_or(repo);
                    (
                        match_configured_uri(uri, configured_uris),
                        classify_source_problem(reason),
                    )
                })
            } else if let Some(rest) = body
                .strip_prefix("Failed to fetch ")
                .or_else(|| body.strip_prefix("GPG error: "))
            {
                let mut parts = rest.splitn(2, ' ');
                let uri = parts.next().unwrap_or("");
                let reason = parts.next().unwrap_or(body);
                if uri.is_empty() {
                    None
                } else {
                    Some((
                        match_configured_uri(uri, configured_uris),
                        classify_source_problem(reason),
                    ))
                }
            } else if let Some(rest) = body.strip_prefix("Release file for ") {
                let mut parts = rest.splitn(2, ' ');
                let uri = parts.next().unwrap_or("");
                let reason = parts.next().unwrap_or(body);
                if uri.is_empty() {
                    None
                } else {
                    Some((
                        match_configured_uri(uri, configured_uris),
                        classify_source_problem(reason),
                    ))
                }
            } else {
                None
            };

        if let Some((uri, problem)) = extracted {
            if seen.insert(uri.clone()) {
                broken.push(BrokenSource { uri, problem });
            }
        }
    }

    broken
}

fn match_configured_uri(raw: &str, configured: &[String]) -> String {
    let trimmed = raw.trim_end_matches('/');
    for cfg in configured {
        let cfg_trim = cfg.trim_end_matches('/');
        if trimmed == cfg_trim || trimmed.starts_with(&format!("{cfg_trim}/")) {
            return cfg.clone();
        }
    }
    raw.to_owned()
}

/// Parses `fwupdmgr get-updates --json` into Raye's [`FirmwareUpdate`] list.
#[must_use]
pub fn parse_fwupd_json(text: &str) -> Vec<FirmwareUpdate> {
    let Ok(root) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let Some(devices) = root.get("Devices").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut updates = Vec::new();
    for dev in devices {
        let device_name = dev
            .get("Name")
            .and_then(Value::as_str)
            .unwrap_or("Firmware")
            .to_owned();
        let device_id = dev
            .get("DeviceId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let current = dev
            .get("Version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let needs_power = dev
            .get("Flags")
            .and_then(Value::as_array)
            .is_some_and(|flags| flags.iter().any(|f| f.as_str() == Some("require-ac")));

        let Some(releases) = dev.get("Releases").and_then(Value::as_array) else {
            continue;
        };
        let Some(rel) = releases.first() else {
            continue;
        };
        let target = rel
            .get("Version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if target.is_empty() || target == current {
            continue;
        }
        let summary = rel
            .get("Summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let size = rel.get("Size").and_then(Value::as_u64).unwrap_or(0);
        let location = rel
            .get("Locations")
            .and_then(Value::as_array)
            .and_then(|l| l.first())
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let sha256 = rel
            .get("Checksum")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .find(|c| c.len() == 64)
            })
            .unwrap_or("")
            .to_owned();

        updates.push(FirmwareUpdate {
            device: device_name,
            device_id,
            from: current,
            to: target,
            summary,
            size,
            sha256,
            location,
            needs_power,
        });
    }
    updates
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::PackageKind;

    #[test]
    fn parses_apt_simulation_removals_and_protected_guard() {
        let sim = "\
Inst firefox [140.0] (141.0 packages.mozilla.org [amd64])
Inst linux-image-7.3.8-raye (7.3.8-1 Raye:resolute [amd64])
Inst raye-settings [2.0.1] (2.0.2 Raye:resolute [amd64])
Remv raye-desktop [2.0.0]
";
        let pkgs = parse_simulation(sim);
        assert_eq!(pkgs.len(), 3);
        assert_eq!(pkgs.first().map(|p| p.kind), Some(PackageKind::App));
        assert_eq!(pkgs.get(1).map(|p| p.kind), Some(PackageKind::Kernel));
        assert_eq!(pkgs.get(1).map(|p| p.restart), Some(true));
        assert_eq!(pkgs.get(2).map(|p| p.restart), Some(false));
        assert_eq!(
            first_protected_removal(sim).as_deref(),
            Some("raye-desktop")
        );
    }

    #[test]
    fn tells_a_full_start_partition_from_a_full_disk() {
        let full = "No space left on device";
        let kept = format!(
            "update-initramfs: Generating /boot/initrd.img-7.0.0-56-generic\ncat: -: {full}\n"
        );
        let unpack = format!(" cannot copy './boot/vmlinuz' to '/boot/vmlinuz.dpkg-new': {full}\n");
        let build = format!(
            "update-initramfs: Generating /boot/initrd.img-1\ncp: error writing '/var/tmp/x': {full}\n"
        );
        let disk = format!(" cannot copy './usr/lib/a.so' to '/usr/lib/a.so.dpkg-new': {full}\n");
        let code = |text: &str| what_is_full(text).map(|(code, _)| code);
        for part in ["FW", "OL"] {
            let early = kept.replace("cat: -:", &format!("cat: /var/tmp/mkinitramfs-{part}_a1B2c3:"));
            assert_eq!(code(&early), Some(ErrorCode::BootFull));
        }
        assert_eq!(code(&kept), Some(ErrorCode::BootFull));
        assert_eq!(code(&unpack), Some(ErrorCode::BootFull));
        assert_eq!(code(&build), Some(ErrorCode::NoSpace));
        assert_eq!(code(&disk), Some(ErrorCode::NoSpace));
        assert_eq!(code("dpkg: error processing package raye-wine\n"), None);
        assert_eq!(
            what_is_full(&kept).map(|(_, line)| line).as_deref(),
            Some("cat: -: No space left on device")
        );
    }

    #[test]
    fn recognizes_all_five_apt_repo_refusal_messages() {
        let configured = vec![
            "mirror+file:/etc/apt/mirrors/raye.list".to_owned(),
            "https://archive.ubuntu.com/ubuntu".to_owned(),
        ];
        let cases = [
            (
                "E: The repository 'mirror+file:/etc/apt/mirrors/raye.list resolute Release' is not signed.",
                SourceProblem::Unsigned,
            ),
            (
                "E: The repository 'mirror+file:/etc/apt/mirrors/raye.list resolute Release' is no longer signed.",
                SourceProblem::Unsigned,
            ),
            (
                "E: The repository 'mirror+file:/etc/apt/mirrors/raye.list resolute Release' provides only weak security information.",
                SourceProblem::Unsigned,
            ),
            (
                "E: The repository 'mirror+file:/etc/apt/mirrors/raye.list resolute Release' does not have a Release file.",
                SourceProblem::Missing,
            ),
            (
                "E: The repository 'mirror+file:/etc/apt/mirrors/raye.list resolute Release' no longer has a Release file.",
                SourceProblem::Missing,
            ),
        ];

        for (line, expected) in cases {
            let broken = parse_failed_sources(line, &configured);
            assert_eq!(broken.len(), 1);
            assert_eq!(broken.first().map(|b| b.problem), Some(expected));
            assert_eq!(
                broken.first().map(|b| b.uri.as_str()),
                Some("mirror+file:/etc/apt/mirrors/raye.list")
            );
        }
    }

    #[test]
    fn parses_apt_status_fd_and_lock_errors() {
        let ev = parse_status_fd_line("pmstatus:raye-settings:62.4000:Unpacking raye-settings");
        assert_eq!(
            ev,
            Some(AptStatusEvent {
                kind: AptStatusKind::PmStatus,
                item: "raye-settings".to_owned(),
                percent: 62,
                message: "Unpacking raye-settings".to_owned(),
            })
        );
        assert!(is_lock_error(
            "E: Could not get lock /var/lib/dpkg/lock-frontend. It is held by process 412 (apt)"
        ));
        assert_eq!(
            classify_apt_error("E: dpkg was interrupted, you must manually run 'dpkg --configure -a'"),
            ErrorCode::Interrupted
        );
        assert_eq!(
            extract_failing_package(
                "dpkg: error processing package nvidia-dkms-570 (--configure):\n"
            )
            .as_deref(),
            Some("nvidia-dkms-570")
        );
    }
}
