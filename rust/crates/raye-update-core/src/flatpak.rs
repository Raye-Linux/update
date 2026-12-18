use serde::{Deserialize, Serialize};

/// A single available Flatpak application or runtime update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlatpakUpdate {
    pub app_id: String,
    pub name: String,
    pub branch: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub download_bytes: u64,
}

/// Parses tab-separated output of:
/// `flatpak remote-ls --updates --columns=application,name,branch,version,origin,size`
#[must_use]
pub fn parse_flatpak_updates(output: &str) -> Vec<FlatpakUpdate> {
    let mut updates = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').map(str::trim).collect();
        let Some(&app_id) = cols.first() else {
            continue;
        };
        if app_id.is_empty() || app_id.eq_ignore_ascii_case("application id") {
            continue;
        }
        let name = cols
            .get(1)
            .copied()
            .filter(|s| !s.is_empty())
            .unwrap_or(app_id)
            .to_owned();
        let branch = cols.get(2).copied().unwrap_or("stable").to_owned();
        let version = cols.get(3).copied().unwrap_or("").to_owned();
        let origin = cols.get(4).copied().unwrap_or("flathub").to_owned();
        let download_bytes = cols
            .get(5)
            .copied()
            .map(parse_human_size_bytes)
            .unwrap_or(0);

        updates.push(FlatpakUpdate {
            app_id: app_id.to_owned(),
            name,
            branch,
            version,
            origin,
            download_bytes,
        });
    }
    updates
}

/// Parses Flatpak human-readable size strings like `"42.5 MB"`, `"120 kB"`, `"1.2 GB"`, or raw bytes.
#[must_use]
pub fn parse_human_size_bytes(raw: &str) -> u64 {
    let cleaned = raw.replace('\u{a0}', " ");
    let mut parts = cleaned.split_whitespace();
    let Some(num_str) = parts.next() else {
        return 0;
    };
    let normalized_num = num_str.replace(',', ".");
    let Ok(val) = normalized_num.parse::<f64>() else {
        return 0;
    };
    if !val.is_finite() || val <= 0.0 {
        return 0;
    }
    let unit = parts.next().unwrap_or("B").to_ascii_lowercase();
    let mult: f64 = match unit.as_str() {
        "kb" | "kib" => 1024.0,
        "mb" | "mib" => 1024.0 * 1024.0,
        "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        (val * mult).round() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flatpak_remote_ls_tsv_and_sizes() {
        let tsv = "\
org.mozilla.firefox\tFirefox\tstable\t141.0\tflathub\t84.5 MB
org.freedesktop.Platform\tFreedesktop Platform\t24.08\t24.08.12\tflathub\t220.0 MB
";
        let updates = parse_flatpak_updates(tsv);
        assert_eq!(updates.len(), 2);
        assert_eq!(
            updates.first().map(|u| u.app_id.as_str()),
            Some("org.mozilla.firefox")
        );
        assert!(updates.first().is_some_and(|u| u.download_bytes > 80_000_000));
    }
}
