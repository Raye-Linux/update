# SPDX-License-Identifier: GPL-3.0-or-later
"""The power went while dpkg unpacked a package: dpkg marks it "must be
reinstalled", refuses to configure it, and apt's own -f install only asks
dpkg to configure it again. Raye Update installs it again itself."""
import os
import shutil
import subprocess

import pytest

from conftest import ru

AUDIT = "The following packages are in a mess due to serious problems during\ninstallation.\n raye-shell  desktop\n"


class CutApt:
    """dpkg with raye-shell marked, until apt installs it again."""

    def __init__(self, cut=("raye-shell",), remove="", works=True, auto=()):
        self.cut, self.remove, self.works, self.auto = list(cut), remove, works, list(auto)
        self.calls = []

    def run(self, cmd, timeout=3600):
        self.calls.append((list(cmd), timeout))
        c = [a for a in cmd if a not in ru.DISK_FAIR]
        if c[0] == "dpkg-query":
            rows = [f"{n} reinstreq" for n in self.cut] + ["bash ok"]
            return 0, "\n".join(rows) + "\n", ""
        if c[:2] == ["dpkg", "--audit"]:
            return 0, AUDIT if self.cut else "", ""
        if c[:2] == ["dpkg", "--configure"]:
            return (1, "", "very bad inconsistent state") if self.cut else (0, "", "")
        if c[:2] == ["apt-mark", "showauto"]:
            return 0, "\n".join(self.auto) + "\n", ""
        if c[0] == "apt-get" and "--reinstall" in c:
            if "-s" in c:
                return 0, self.remove, ""
            if self.works:
                self.cut = []
                return 0, "", ""
            return 100, "", "E: no file"
        return 0, "", ""

    def ran(self, *words):
        return [c for c, _ in self.calls if all(w in c for w in words) and "-s" not in c]


@pytest.fixture
def journal(tmp_path, monkeypatch):
    (tmp_path / "updates").mkdir()
    monkeypatch.setattr(ru, "DPKG_UPDATES", str(tmp_path / "updates"))


def test_heal_installs_the_cut_package_again(paths, journal, monkeypatch):
    apt = CutApt()
    monkeypatch.setattr(ru, "run", apt.run)
    st = ru.State(phase="error", error={"code": "repair-failed", "detail": "raye-shell"})
    assert ru.heal(st) is True
    again = apt.ran("--reinstall", "raye-shell")
    assert len(again) == 1 and "-y" in again[0] and "bash" not in again[0]
    assert [t for c, t in apt.calls if c == again[0]] == [None]   # never killed on a timer
    assert st.phase == "idle" and st.error is None


def test_a_pc_without_a_cut_package_installs_nothing_again(paths, journal, monkeypatch):
    apt = CutApt(cut=())
    monkeypatch.setattr(ru, "run", apt.run)
    assert ru.reinstall_cut() == ""
    assert not apt.ran("--reinstall")


def test_installing_again_never_removes_a_protected_package(paths, journal, monkeypatch):
    apt = CutApt(remove="Remv raye-desktop [1.1.0]\n")
    monkeypatch.setattr(ru, "run", apt.run)
    st = ru.State(phase="idle")
    assert ru.heal(st) is False
    assert not apt.ran("--reinstall") and st.error["code"] == "repair-failed"


def test_a_package_that_came_along_stays_automatic(paths, journal, monkeypatch):
    apt = CutApt(cut=("raye-shell", "libfoo:i386"), auto=("libfoo:i386",))
    monkeypatch.setattr(ru, "run", apt.run)
    ru.reinstall_cut()
    assert apt.ran("apt-mark", "auto") == [["apt-mark", "auto", "libfoo:i386"]]


def test_the_install_at_start_up_does_it_before_the_rest(monkeypatch):
    apt = CutApt()
    monkeypatch.setattr(ru, "run", apt.run)
    seen = []
    monkeypatch.setattr(ru, "run_with_status", lambda cmd, cb: seen.append(list(apt.cut)) or (0, ""))
    ok, _ = ru.install_packages(lambda p: None)
    assert ok and seen == [[]]
    assert "--no-download" in apt.ran("--reinstall")[0]


def test_a_held_package_is_not_installed_again_at_start_up(monkeypatch):
    apt = CutApt(cut=("linux-image-7.3-raye",))
    monkeypatch.setattr(ru, "run", apt.run)
    ru.reinstall_cut(held={"linux-image-7.3-raye"})
    assert not apt.ran("--reinstall")


@pytest.mark.skipif(not (shutil.which("dpkg-deb") and shutil.which("dpkg-query")), reason="needs dpkg")
def test_the_mark_is_read_from_a_real_dpkg_database(tmp_path, monkeypatch):
    (tmp_path / "info").mkdir()
    (tmp_path / "status").write_text("".join(
        f"Package: {n}\nStatus: install {flag} {state}\nVersion: 1\nArchitecture: all\n"
        "Maintainer: Raye <raye@example.org>\nDescription: test\n\n"
        for n, flag, state in (("whole", "ok", "installed"), ("cut", "reinstreq", "unpacked"),
                               ("half", "reinstreq", "half-installed"))))
    env = dict(os.environ, DPKG_ADMINDIR=str(tmp_path))

    def run(cmd, timeout=3600):
        p = subprocess.run(cmd, capture_output=True, text=True, env=env)
        return p.returncode, p.stdout, p.stderr
    monkeypatch.setattr(ru, "run", run)
    assert ru.cut_packages() == ["cut", "half"]
