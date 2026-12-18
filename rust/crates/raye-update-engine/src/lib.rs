//! Orchestration engine for Raye Update v3: check, live/offline apply, Flatpak,
//! self-heal repair, Snapper restore points & rollback, scheduling, archive-check, and diagnostics.

pub mod apply;
pub mod check;
pub mod events;
pub mod repair;
pub mod rollback;
pub mod schedule;
pub mod store;
