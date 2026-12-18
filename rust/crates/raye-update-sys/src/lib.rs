//! Isolated OS boundary for Raye Update: argv-only subprocess execution,
//! Snapper/Btrfs snapshot hooks, non-blocking dpkg lock inspection, atomic
//! file persistence, and a deterministic fault-injecting [`fake::FakeSystem`].

pub mod fake;
pub mod linux;
pub mod traits;
