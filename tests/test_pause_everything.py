# SPDX-License-Identifier: GPL-3.0-or-later
"""A pause stops every download and install, not only Raye Update's own.

Users: "always updates even when paused" (2026-12-18). On a PC with updates
paused, apt-daily.service still downloaded every upgradeable package,
apt-daily-upgrade.service ran unattended-upgrades for 10+ minutes at 97 % of
a core, and the Store's daily app update ran. `raye-update paused` is the
one question all of them ask (as ExecCondition) before they start."""
import os
import re
import subprocess

import pytest

from conftest import HERE, ru

ROOT = os.path.join(HERE, "..")
DATA = os.path.join(ROOT, "data")
PAUSED_UNITS = ("apt-daily.service", "apt-daily-upgrade.service")
USER_PAUSED_UNITS = ("raye-store-autoupdate.service",)


def paused_state(**kw):
    return ru.State(phase="paused", pausedUntil=9e12, **kw)


# --- `raye-update paused`: the question the other units ask -------------------

def test_paused_command_says_yes_without_root(paths, monkeypatch, capsys):
    monkeypatch.setattr(ru.os, "geteuid", lambda: 1000)
    ru.save(paused_state())
    assert ru.main(["raye-update", "paused"]) == 0
    assert "paused" in capsys.readouterr().out


def test_paused_command_says_no_when_not_paused(paths, monkeypatch):
    monkeypatch.setattr(ru.os, "geteuid", lambda: 1000)
    ru.save(ru.State())
    assert ru.main(["raye-update", "paused"]) == ru.NOT_PAUSED


def test_paused_command_says_no_once_the_pause_is_over(paths, monkeypatch):
    monkeypatch.setattr(ru.os, "geteuid", lambda: 1000)
    ru.save(ru.State(phase="paused", pausedUntil=1.0))
    assert ru.main(["raye-update", "paused"]) == ru.NOT_PAUSED


def test_paused_command_with_no_state_file_is_not_paused(paths, monkeypatch):
    monkeypatch.setattr(ru.os, "geteuid", lambda: 1000)
    assert ru.main(["raye-update", "paused"]) == ru.NOT_PAUSED


def test_not_paused_code_is_not_the_one_of_a_crash():
    # a traceback exits with 1: that must never read as "paused"
    assert ru.NOT_PAUSED not in (0, 1)


# --- the unit files -----------------------------------------------------------

def dropin(unit, user=False):
    kind = "user" if user else "system"
    return os.path.join(DATA, f"{kind}-{unit}.d-raye-update-pause.conf")


def exec_conditions(path):
    with open(path) as f:
        text = f.read()
    return re.findall(r"^ExecCondition=(.*)$", text, re.M)


@pytest.mark.parametrize("unit", PAUSED_UNITS)
def test_system_units_are_skipped_while_paused(unit):
    conds = exec_conditions(dropin(unit))
    assert len(conds) == 1 and "raye-update paused" in conds[0]


@pytest.mark.parametrize("unit", USER_PAUSED_UNITS)
def test_user_units_are_skipped_while_paused(unit):
    conds = exec_conditions(dropin(unit, user=True))
    assert len(conds) == 1 and "raye-update paused" in conds[0]


def test_every_drop_in_is_installed_where_systemd_reads_it():
    with open(os.path.join(ROOT, "debian", "install")) as f:
        lines = f.read()
    for unit in PAUSED_UNITS:
        assert f"data/{os.path.basename(dropin(unit))} usr/lib/systemd/system/{unit}.d" in lines
    for unit in USER_PAUSED_UNITS:
        assert f"data/{os.path.basename(dropin(unit, True))} usr/lib/systemd/user/{unit}.d" in lines


def run_condition(tmp_path, rc):
    """Run the unit's ExecCondition with a stand-in `raye-update` that exits rc
    (None: no such program). Returns the shell's exit code: 0 = the unit runs,
    1 = systemd skips it quietly (ExecCondition: 1 to 254 is a skip, 255 a failure)."""
    cond = exec_conditions(dropin("apt-daily.service"))[0]
    fake = tmp_path / "raye-update"
    if rc is not None:
        fake.write_text(f"#!/bin/sh\nexit {rc}\n")
        fake.chmod(0o755)
    cond = cond.replace("/usr/bin/raye-update", str(fake)).replace("$$", "$")        # systemd turns $$ into $
    return subprocess.run(["/bin/sh", "-c", re.sub(r"^/bin/sh -c '(.*)'$", r"\1", cond)]).returncode


def test_condition_skips_the_unit_while_paused(tmp_path):
    assert run_condition(tmp_path, 0) == 1


def test_condition_runs_the_unit_when_not_paused(tmp_path):
    assert run_condition(tmp_path, ru.NOT_PAUSED) == 0


def test_condition_runs_the_unit_when_raye_update_crashes(tmp_path):
    # a broken raye-update must not stop security work for ever
    assert run_condition(tmp_path, 1) == 0


def test_condition_runs_the_unit_when_raye_update_is_gone(tmp_path):
    assert run_condition(tmp_path, None) == 0


# --- the install in use ---------------------------------------------------------

def test_the_live_install_that_follows_a_download_does_nothing_while_paused(paths, monkeypatch):
    seen = []
    monkeypatch.setattr(ru, "install_live", lambda *a, **k: seen.append(k) or a[0])
    ru.save(paused_state())
    assert ru.run_live(["auto"], 1000.0) == 0
    assert seen == []


def test_the_install_button_still_installs_while_paused(paths, monkeypatch):
    seen = []
    monkeypatch.setattr(ru, "install_live", lambda *a, **k: seen.append(k) or a[0])
    ru.save(paused_state())
    ru.run_live(["now"], 1000.0)
    assert len(seen) == 1


def test_a_pause_uses_up_the_check_mark_so_it_is_not_read_after_the_pause(paths, monkeypatch, tmp_path):
    mark = tmp_path / "check-asked"
    mark.write_text("1\n")
    monkeypatch.setattr(ru, "CHECK_ASKED", str(mark))
    ru.save(paused_state())
    ru.run_auto(ru.load(), "auto", 1000.0)
    assert not mark.exists()


def test_the_docstring_no_longer_promises_security_fixes_during_a_pause():
    assert "Security fixes keep coming through" not in (ru.__doc__ or "")


def test_apt_does_not_download_everything_on_its_own_every_day():
    # raye-system's 21raye-periodic turns it on; this file sorts after it
    with open(os.path.join(DATA, "22raye-update-no-predownload")) as f:
        assert 'APT::Periodic::Download-Upgradeable-Packages "0";' in f.read()
    with open(os.path.join(ROOT, "debian", "install")) as f:
        assert "data/22raye-update-no-predownload etc/apt/apt.conf.d" in f.read()


def test_the_terminal_command_asks_paused_without_pkexec():
    # the Store's unit runs as the person, not root: through pkexec it exits 127
    with open(os.path.join(ROOT, "src", "raye-update")) as f:
        case = re.search(r"^\s+(status\|[^)]*)\) exec", f.read(), re.M).group(1)
    assert "paused" in case.split("|")
