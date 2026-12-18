use serde::{Deserialize, Serialize};

/// Lifecycle stage of a Btrfs/Snapper restore point hook around an update transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SnapshotStage {
    Pre,
    Post,
    Rollback,
}

/// Structured rollback/restore-point metadata aligned with Raye Linux's Snapper/Btrfs design.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotMetadata {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_id: Option<String>,
    pub description: String,
    pub created_at: u64,
}
