# SPDX-License-Identifier: GPL-3.0-or-later
"""Another install that is running (the Store's daily update, an install in
use, apt in a terminal) is not an update cut short. Raye Update 1.0.9 and
1.0.10 took dpkg's journal and its audit of that running install for an
interrupted one, could not get dpkg's lock to "repair" it and stopped on
"An earlier update was interrupted and couldn't be repaired yet": nothing
downloaded, no restart was ever asked for (2026-12-16, theme 1.0.18)."""
import subprocess
import sys

import pytest

from conftest import ru
from test_selfheal import Apt, FIX_SIM


@pytest.fixture
def journal(tmp_path, monkeypatch):
    d = tmp_path / "updates"
    d.mkdir()
    monkeypatch.setattr(ru, "DPKG_UPDATES", str(d))
    return d


HOLD = ("import fcntl, os, sys, time\n"
        "fd = os.open(sys.argv[1], os.O_RDWR | os.O_CREAT)\n"
        "fcntl.lockf(fd, fcntl.LOCK_EX)\n"
        "print('held', flush=True)\n"
        "time.sleep(30)\n")


def hold(path):
    p = subprocess.Popen([sys.executable, "-c", HOLD, str(path)], stdout=subprocess.PIPE, text=True)
    assert p.stdout.readline().strip() == "held"
    return p


def test_a_lock_another_program_holds_is_seen(tmp_path):
    lock = tmp_path / "lock-frontend"
    lock.write_text("")
    holder = hold(lock)
    try:
        assert ru.dpkg_busy([str(lock)]) is True
    finally:
        holder.kill()
        holder.wait()
    assert ru.dpkg_busy([str(lock)]) is False


def test_no_lock_file_is_not_busy(tmp_path):
    assert ru.dpkg_busy([str(tmp_path / "missing")]) is False


def test_looking_at_the_lock_never_keeps_it(tmp_path):
    lock = tmp_path / "lock"
    lock.write_text("")
    assert ru.dpkg_busy([str(lock)]) is False
    holder = hold(lock)          # another program takes it right after
    holder.kill()
    holder.wait()


def test_a_running_install_is_not_repaired(paths, journal, monkeypatch):
    (journal / "0003").write_text("")
    apt = Apt(audit=" raye-shell half configured\n", fix_sim=FIX_SIM)
    monkeypatch.setattr(ru, "run", apt.run)
    monkeypatch.setattr(ru, "dpkg_busy", lambda paths=None: True)
    st = ru.State(phase="ready")
    assert ru.heal(st) is True
    assert not apt.ran("--configure") and not apt.ran("-y", "-f")
    assert st.phase == "ready" and st.error is None


def test_a_running_install_does_not_swap_nvidia_either(paths, journal, monkeypatch):
    monkeypatch.setattr(ru, "dpkg_busy", lambda paths=None: True)
    monkeypatch.setattr(ru, "swap_nvidia_dkms", lambda: pytest.fail("no apt install while dpkg is busy"))
    assert ru.heal(ru.State()) is True


class Locked(Apt):
    """dpkg and apt find the lock taken by another install."""

    def run(self, cmd, timeout=3600):
        self.calls.append((list(cmd), timeout))
        c = [a for a in cmd if a not in ("ionice", "-c2", "-n7")]
        if c[:2] == ["dpkg", "--audit"]:
            return 0, self.audit, ""
        if c[:2] == ["dpkg", "--configure"]:
            return 2, "", "dpkg: error: dpkg frontend lock was locked by /usr/bin/dpkg process with pid 2678\n"
        if c[0] == "apt-get" and "-s" in c and "-f" in c:
            return 0, self.fix_sim, ""
        if c[0] == "apt-get" and "-f" in c:
            return 100, "", "E: Could not get lock /var/lib/dpkg/lock-frontend. It is held by process 2678 (dpkg)\n"
        return 0, "", ""


def test_an_install_that_starts_during_the_repair_is_not_a_failure(paths, journal, monkeypatch):
    """The lock was free when the repair began; another install took it
    before dpkg --configure -a could: the next run looks again, no error."""
    busy = iter([False])
    monkeypatch.setattr(ru, "dpkg_busy", lambda paths=None: next(busy, True))
    monkeypatch.setattr(ru, "swap_nvidia_dkms", lambda: False)
    apt = Locked(audit=" slow-test half configured\n", fix_sim=FIX_SIM)
    monkeypatch.setattr(ru, "run", apt.run)
    st = ru.State(phase="ready")
    assert ru.heal(st) is True
    assert st.error is None and st.phase == "ready"


def test_the_lock_message_of_dpkg_itself_is_a_lock_error():
    assert ru.is_lock_error("dpkg: error: dpkg frontend lock was locked by /usr/bin/dpkg process with pid 2678")


def test_a_real_failure_is_still_a_failure(paths, journal, monkeypatch):
    monkeypatch.setattr(ru, "dpkg_busy", lambda paths=None: False)
    monkeypatch.setattr(ru, "swap_nvidia_dkms", lambda: False)
    apt = Apt(audit=" raye-wine\n", fix_sim=FIX_SIM, stuck=True, fix_rc=100)
    monkeypatch.setattr(ru, "run", apt.run)
    st = ru.State()
    assert ru.heal(st) is False
    assert st.error["code"] == "repair-failed"


def test_auto_during_another_install_looks_for_updates(paths, journal, monkeypatch):
    """The reported PC: a look while another install ran. 1.0.10 ended on
    repair-failed and never looked; now the check runs (and waits for the
    lock like with any other busy apt)."""
    monkeypatch.setattr(ru, "HEAL", True)
    (journal / "0001").write_text("")
    apt = Apt(audit=" slow-test half configured\n", fix_sim=FIX_SIM)
    monkeypatch.setattr(ru, "run", apt.run)
    monkeypatch.setattr(ru, "dpkg_busy", lambda paths=None: True)
    looked = []

    def check(st, now, asked=False):
        looked.append(1)
        st.phase, st.error = "idle", None
        return st
    monkeypatch.setattr(ru, "check", check)
    monkeypatch.setattr(ru, "take_check_asked", lambda: False)
    monkeypatch.setattr(ru, "retry_soon", lambda: None)
    assert ru.run_auto(ru.State(phase="error", error={"code": "repair-failed", "detail": ""}), "check", 1000) == 0
    assert looked == [1]


def test_a_run_that_waits_for_another_install_comes_back_soon(paths, monkeypatch):
    """Waiting for a busy apt used to mean the next timer, six hours later."""
    def busy(st, now, asked=False):
        st.phase, st.waitReason = "waiting", "busy"
        return st
    monkeypatch.setattr(ru, "check", busy)
    monkeypatch.setattr(ru, "take_check_asked", lambda: False)
    asked = []
    monkeypatch.setattr(ru, "retry_soon", lambda: asked.append(1))
    ru.run_auto(ru.State(), "auto", 1000)
    assert asked == [1]


def test_a_run_that_did_not_wait_is_not_brought_back(paths, monkeypatch):
    monkeypatch.setattr(ru, "check", lambda st, now, asked=False: st)
    monkeypatch.setattr(ru, "take_check_asked", lambda: False)
    monkeypatch.setattr(ru, "retry_soon", lambda: pytest.fail("no retry"))
    ru.run_auto(ru.State(phase="idle"), "check", 1000)


def test_retry_soon_is_a_one_shot_timer(monkeypatch, tmp_path):
    calls = []
    monkeypatch.setattr(ru, "run", lambda cmd, timeout=3600: calls.append(cmd) or (0, "", ""))
    monkeypatch.setattr(ru, "SYSTEMD_RUN_DIR", str(tmp_path))
    ru.retry_soon()
    cmd = calls[0]
    assert cmd[0] == "systemd-run" and "--unit=raye-update-retry" in cmd
    assert f"--on-active={ru.BUSY_RETRY}" in cmd
    assert cmd[-3:] == ["start", "--no-block", "raye-update.service"]
    assert 300 <= ru.BUSY_RETRY <= 3600


def test_retry_soon_outside_systemd_does_nothing(monkeypatch, tmp_path):
    monkeypatch.setattr(ru, "run", lambda *a, **k: pytest.fail("no systemd here"))
    monkeypatch.setattr(ru, "SYSTEMD_RUN_DIR", str(tmp_path / "none"))
    ru.retry_soon()
