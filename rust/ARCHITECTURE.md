# Raye Update v3 (Rust) — Architecture

## Design Guarantees

- **Zero `unsafe` code** (`unsafe_code = "forbid"` workspace-wide): APT, dpkg, Flatpak, fwupd, and Snapper are orchestrated via strict argv-only subprocesses (zero shell invocation, zero `libapt-pkg` C++ FFI hazards).
- **Zero panics**: Workspace Clippy lints deny `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `todo`, `unimplemented`, `print_stdout`, `print_stderr`, and `unwrap_in_result`.
- **Full Raye Linux v2 Parity**:
  - Atomic `/var/lib/raye-update/state.json` schema v2 with v1 compatibility keys and owner-key preservation (`armed`, `pausedUntil`, `activeHours`, `autoRestart`).
  - Live vs. offline package split (`OFFLINE_PACKAGES` / `OFFLINE_SOURCES`) with Raye's live exceptions (`grub-theme-*`, `qml6-module-org-raye-*`).
  - `storeApps` handoff: Raye Store owns third-party apps; `check` reports `flatpakPending` by default for visibility while `apply` keeps Flatpak strictly opt-in (`--include-flatpak`).
  - Non-blocking dpkg lock detection (`waitReason: "busy"` instead of treating active installs as broken).
  - Self-heal `repair`: Clang-kernel `nvidia-dkms-*` → `linux-modules-nvidia-*-raye` swap, `dpkg --configure -a`, and `PROTECTED_PACKAGES` removal guard before `apt-get -f install`.
  - Pre/post Btrfs/Snapper restore point hooks (`SnapshotHook`) with `DISABLE_APT_SNAPSHOT=yes` during APT runs.
  - Offline firmware SHA-256 verification and `raye-tpm prepare-firmware` LUKS-lockout guard.

## Build & Verify

```bash
cd rust
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p raye-update-cli -- --dry-run --json check
```
