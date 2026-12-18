//! Pure domain models, state v2/v1 schema, Raye package policy, APT/Flatpak/fwupd
//! parsers, archive verification, preflight checks, and snapshot metadata.
//!
//! Zero I/O, zero `unsafe`, zero panics.

pub mod apt_parse;
pub mod archive;
pub mod error;
pub mod flatpak;
pub mod policy;
pub mod preflight;
pub mod snapshot;
pub mod state;
