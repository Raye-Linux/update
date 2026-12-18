use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{UpdateError, Result};

/// Pinned Raye Linux official archive primary GPG key fingerprints (40 uppercase hex chars).
pub const ARCHIVE_FINGERPRINTS: &[&str] = &["EA7369D4C3A310B2DF3DFC16D3AA2E625DDE161E"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ArchiveProblem {
    NoSource,
    NoAddress,
    InsecureAddress,
    ProvisionalAddress,
    NoKey,
    KeyMissing,
    KeyUnreadable,
    BadFingerprint,
    WrongKey,
    KeyNotPinned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ArchiveNote {
    KeyNotPinned,
    KeyNotRead,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveConfig {
    pub source: String,
    pub exists: bool,
    pub uris: Vec<String>,
    pub addresses: Vec<String>,
    pub keyring: Option<String>,
    pub keyring_exists: bool,
    /// Primary key fingerprints read from `keyring` via gpg (None if gpg unavailable).
    pub keyring_fingerprints: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveCheckReport {
    pub config: ArchiveConfig,
    pub release: bool,
    pub pinned: Vec<String>,
    pub problems: Vec<ArchiveProblem>,
    pub notes: Vec<ArchiveNote>,
}

/// Parses a single-stanza Deb822 file (e.g. `raye.sources` / `raye-insider.sources`).
#[must_use]
pub fn parse_deb822(text: &str) -> BTreeMap<String, String> {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    let mut current_key: Option<String> = None;

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if raw_line.starts_with(' ') || raw_line.starts_with('\t') {
            if let Some(ref key) = current_key {
                if let Some(val) = map.get_mut(key) {
                    val.push(' ');
                    val.push_str(trimmed);
                }
            }
            continue;
        }
        if let Some((k, v)) = raw_line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            map.insert(key.clone(), v.trim().to_owned());
            current_key = Some(key);
        }
    }
    map
}

/// Parses a `gpg --with-colons --show-keys` output and returns PRIMARY key fingerprints only
/// (subkey `fpr:` lines are ignored, matching `docs/archive.md`).
#[must_use]
pub fn parse_gpg_primary_fingerprints(colons_output: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut expect_primary_fpr = false;

    for line in colons_output.lines() {
        let mut fields = line.split(':');
        let Some(rec_type) = fields.next() else {
            continue;
        };
        match rec_type {
            "pub" => expect_primary_fpr = true,
            "sub" | "ssb" => expect_primary_fpr = false,
            "fpr" if expect_primary_fpr => {
                if let Some(fpr) = fields.nth(8) {
                    let upper = fpr.trim().to_ascii_uppercase();
                    if is_well_formed_fingerprint(&upper) {
                        out.push(upper);
                    }
                }
                expect_primary_fpr = false;
            }
            _ => {}
        }
    }
    out
}

/// Strictly validates a 40-hex-character SHA-1/v4 GPG fingerprint.
#[must_use]
pub fn is_well_formed_fingerprint(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

#[must_use]
pub fn is_provisional_host(uri: &str) -> bool {
    let without_scheme = uri
        .split_once("://")
        .map_or(uri, |(_, rest)| rest);
    let authority = without_scheme
        .split('/')
        .next()
        .unwrap_or("")
        .split('@')
        .next_back()
        .unwrap_or("");
    let host = if authority.starts_with('[') {
        authority
            .trim_start_matches('[')
            .split(']')
            .next()
            .unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    }
    .to_ascii_lowercase();

    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".example")
        || host.ends_with(".invalid")
        || host.ends_with(".test")
        || host.ends_with(".local")
    {
        return true;
    }
    // Reject bare IPv4/IPv6 literals as provisional stand-ins.
    host.parse::<std::net::IpAddr>().is_ok()
}

/// Evaluates Raye archive configuration integrity per `docs/archive.md`.
#[must_use]
pub fn evaluate_archive(
    cfg: ArchiveConfig,
    pinned: &[&str],
    release_mode: bool,
) -> ArchiveCheckReport {
    let mut problems = Vec::new();
    let mut notes = Vec::new();

    if !cfg.exists {
        problems.push(ArchiveProblem::NoSource);
    } else {
        if cfg.addresses.is_empty() {
            problems.push(ArchiveProblem::NoAddress);
        }
        for addr in &cfg.addresses {
            let lower = addr.to_ascii_lowercase();
            if lower.starts_with("http://")
                && !problems.contains(&ArchiveProblem::InsecureAddress)
            {
                problems.push(ArchiveProblem::InsecureAddress);
            }
            if release_mode
                && is_provisional_host(addr)
                && !problems.contains(&ArchiveProblem::ProvisionalAddress)
            {
                problems.push(ArchiveProblem::ProvisionalAddress);
            }
        }

        match cfg.keyring {
            None => problems.push(ArchiveProblem::NoKey),
            Some(_) if !cfg.keyring_exists => problems.push(ArchiveProblem::KeyMissing),
            Some(_) => match cfg.keyring_fingerprints {
                None => {
                    if release_mode {
                        problems.push(ArchiveProblem::KeyNotPinned);
                    } else {
                        notes.push(ArchiveNote::KeyNotRead);
                    }
                }
                Some(ref keys) if keys.is_empty() => {
                    problems.push(ArchiveProblem::KeyUnreadable);
                }
                Some(ref keys) => {
                    if pinned.is_empty() {
                        if release_mode {
                            problems.push(ArchiveProblem::KeyNotPinned);
                        } else {
                            notes.push(ArchiveNote::KeyNotPinned);
                        }
                    } else if pinned.iter().any(|p| !is_well_formed_fingerprint(p)) {
                        problems.push(ArchiveProblem::BadFingerprint);
                    } else {
                        let matches_any = pinned.iter().any(|pin| {
                            keys.iter().any(|k| k.eq_ignore_ascii_case(pin))
                        });
                        if !matches_any {
                            problems.push(ArchiveProblem::WrongKey);
                        }
                    }
                }
            },
        }
    }

    ArchiveCheckReport {
        config: cfg,
        release: release_mode,
        pinned: pinned.iter().map(|s| (*s).to_owned()).collect(),
        problems,
        notes,
    }
}

/// Raye Insider channels (`docs/insider.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateChannel {
    Stable,
    PublicBeta,
    Beta,
    Dev,
    Unknown,
}

impl UpdateChannel {
    pub fn parse_selectable(raw: &str) -> Result<Self> {
        match raw {
            "stable" => Ok(Self::Stable),
            "public-beta" => Ok(Self::PublicBeta),
            "beta" => Ok(Self::Beta),
            "dev" => Ok(Self::Dev),
            other => Err(UpdateError::validation(
                "channel",
                format!("unknown channel '{other}' (expected stable|public-beta|beta|dev)"),
            )),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::PublicBeta => "public-beta",
            Self::Beta => "beta",
            Self::Dev => "dev",
            Self::Unknown => "unknown",
        }
    }

    #[must_use]
    pub const fn primary_suite(self) -> &'static str {
        match self {
            Self::Stable | Self::Unknown => "",
            Self::PublicBeta => "resolute-public-beta",
            Self::Beta => "resolute-beta",
            Self::Dev => "resolute-dev",
        }
    }

    /// Suites written to `raye-insider.sources` (includes less experimental suites).
    #[must_use]
    pub const fn insider_suites(self) -> &'static [&'static str] {
        match self {
            Self::PublicBeta => &["resolute-public-beta"],
            Self::Beta => &["resolute-beta", "resolute-public-beta"],
            Self::Dev => &["resolute-dev", "resolute-beta", "resolute-public-beta"],
            Self::Stable | Self::Unknown => &[],
        }
    }
}

#[must_use]
pub fn channel_from_insider_source(text: &str) -> UpdateChannel {
    let fields = parse_deb822(text);
    let first_suite = fields
        .get("suites")
        .and_then(|s| s.split_whitespace().next())
        .unwrap_or("");
    match first_suite {
        "resolute-public-beta" => UpdateChannel::PublicBeta,
        "resolute-beta" => UpdateChannel::Beta,
        "resolute-dev" => UpdateChannel::Dev,
        _ => UpdateChannel::Unknown,
    }
}

pub fn render_insider_source(
    channel: UpdateChannel,
    uris: &[String],
    keyring: &str,
) -> Result<String> {
    let suites = channel.insider_suites();
    if suites.is_empty() {
        return Err(UpdateError::validation(
            "channel",
            "stable channel does not use an insider sources file",
        ));
    }
    if uris.is_empty() || keyring.is_empty() {
        return Err(UpdateError::validation(
            "archive",
            "Raye archive URIs and Signed-By keyring are required to enable Insider channel",
        ));
    }
    Ok(format!(
        "# Raye Insider channel, written by Raye Update. Change it in\n\
         # Settings > Raye Update > Raye Insider (or: raye-update channel set stable).\n\
         Types: deb\n\
         URIs: {}\n\
         Suites: {}\n\
         Components: main\n\
         Architectures: amd64\n\
         Signed-By: {keyring}\n",
        uris.join(" "),
        suites.join(" ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpg_parser_ignores_subkey_fingerprints() {
        let colons = "\
pub:-:4096:1:AAA:1700000000:::-:::scESC::::::23::0:
fpr:::::::::0123456789ABCDEF0123456789ABCDEF01234567:
sub:-:4096:1:BBB:1700000000::::::e::::::23:
fpr:::::::::FEDCBA9876543210FEDCBA9876543210FEDCBA98:
";
        let keys = parse_gpg_primary_fingerprints(colons);
        assert_eq!(keys, vec!["0123456789ABCDEF0123456789ABCDEF01234567"]);
    }

    #[test]
    fn archive_check_enforces_https_pinning_and_release_mode() {
        let cfg = ArchiveConfig {
            source: "/etc/apt/sources.list.d/raye.sources".to_owned(),
            exists: true,
            uris: vec!["mirror+file:/etc/apt/mirrors/raye.list".to_owned()],
            addresses: vec!["http://dl.example/packages".to_owned()],
            keyring: Some("/usr/share/keyrings/raye-archive-keyring.gpg".to_owned()),
            keyring_exists: true,
            keyring_fingerprints: Some(vec![
                "0123456789ABCDEF0123456789ABCDEF01234567".to_owned(),
            ]),
        };
        let report = evaluate_archive(cfg, &[], true);
        assert!(report.problems.contains(&ArchiveProblem::InsecureAddress));
        assert!(report.problems.contains(&ArchiveProblem::ProvisionalAddress));
        assert!(report.problems.contains(&ArchiveProblem::KeyNotPinned));
    }

    #[test]
    fn archive_check_passes_with_valid_https_and_matching_40_hex_pin() {
        let pin = "0123456789ABCDEF0123456789ABCDEF01234567";
        let cfg = ArchiveConfig {
            source: "/etc/apt/sources.list.d/raye.sources".to_owned(),
            exists: true,
            uris: vec!["https://dl.rayelinux.com/packages".to_owned()],
            addresses: vec!["https://dl.rayelinux.com/packages".to_owned()],
            keyring: Some("/usr/share/keyrings/raye-archive-keyring.gpg".to_owned()),
            keyring_exists: true,
            keyring_fingerprints: Some(vec![pin.to_owned()]),
        };
        let report = evaluate_archive(cfg, &[pin], true);
        assert!(report.problems.is_empty());
        assert!(report.notes.is_empty());
    }

    #[test]
    fn official_pinned_fingerprint_accepts_valid_and_rejects_mismatch_or_missing() {
        let valid_cfg = ArchiveConfig {
            source: "/etc/apt/sources.list.d/raye.sources".to_owned(),
            exists: true,
            uris: vec!["mirror+file:/etc/apt/mirrors/raye.list".to_owned()],
            addresses: vec!["https://dl.rayelinux.com/apt/".to_owned()],
            keyring: Some("/usr/share/keyrings/raye-archive-keyring.gpg".to_owned()),
            keyring_exists: true,
            keyring_fingerprints: Some(vec![
                "EA7369D4C3A310B2DF3DFC16D3AA2E625DDE161E".to_owned(),
            ]),
        };
        let ok = evaluate_archive(valid_cfg.clone(), ARCHIVE_FINGERPRINTS, false);
        assert!(ok.problems.is_empty());
        assert!(ok.notes.is_empty());

        let mut mismatch_cfg = valid_cfg.clone();
        mismatch_cfg.keyring_fingerprints =
            Some(vec!["0000000000000000000000000000000000000000".to_owned()]);
        let wrong = evaluate_archive(mismatch_cfg, ARCHIVE_FINGERPRINTS, false);
        assert_eq!(wrong.problems, vec![ArchiveProblem::WrongKey]);

        let mut missing_cfg = valid_cfg;
        missing_cfg.keyring_exists = false;
        missing_cfg.keyring_fingerprints = None;
        let missing = evaluate_archive(missing_cfg, ARCHIVE_FINGERPRINTS, false);
        assert_eq!(missing.problems, vec![ArchiveProblem::KeyMissing]);
    }
}
