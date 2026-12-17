# SPDX-License-Identifier: GPL-3.0-or-later
"""Raye Update installs its own new version from inside raye-update.service
(update_myself_first, rescue_myself, and apt's -f install in heal). debhelper
stopped that very unit in the new package's preinst on upgrade (a unit with
--no-start): apt and dpkg were killed half way, raye-update was left
half-installed and every next run died the same way ("An earlier update was
interrupted and couldn't be repaired yet", 1.0.9 to 1.0.10 on 2026-12-16;
VM 175 snapshot selfkill-loop)."""
from pathlib import Path

RULES = (Path(__file__).resolve().parent.parent / "debian/rules").read_text()


def _line(unit):
    return [l for l in RULES.splitlines() if l.strip().startswith("dh_installsystemd ") and l.rstrip().endswith(unit)]


def test_the_unit_that_installs_raye_update_is_never_stopped_by_its_upgrade():
    (line,) = _line(" raye-update.service")
    assert "--no-stop-on-upgrade" in line


def test_neither_is_the_install_in_use_nor_the_start_up_install():
    assert "--no-stop-on-upgrade" in _line(" raye-update-install.service")[0]
    live = [l for l in RULES.splitlines() if "raye-update-live@" in l]
    # a template unit debhelper does not touch: nothing stops it on upgrade
    assert all("dh_installsystemd" not in l or "--no-stop-on-upgrade" in l for l in live)
