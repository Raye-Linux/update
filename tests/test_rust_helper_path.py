# SPDX-License-Identifier: GPL-3.0-or-later
"""Raye Settings uses the Rust helper as the signed-in user as soon as
/usr/bin/raye-update-rs exists, and every check then failed on
/var/lib/raye-update/state.json (Permission denied). The helper stays
opt-in, out of /usr/bin, so Settings takes the pkexec path."""
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HELPER = "/usr/libexec/raye-update-rs"


def test_rust_helper_is_not_installed_in_usr_bin():
    rules = (ROOT / "debian/rules").read_text()
    assert "usr/bin/raye-update-rs" not in rules
    assert "debian/raye-update" + HELPER in rules


def test_wrapper_and_policy_name_the_same_helper():
    assert f"rust_bin=${{RAYE_UPDATE_RS_BIN:-{HELPER}}}" in (ROOT / "src/raye-update").read_text()
    policy = (ROOT / "data/org.raye.update-rs.policy").read_text()
    assert f'"org.freedesktop.policykit.exec.path">{HELPER}<' in policy
