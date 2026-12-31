# SPDX-License-Identifier: GPL-3.0-or-later
"""After leaving a beta, Raye's own archive pin (priority 1001) names the
older Plasma of Stable. apt then offers it as an update, and refuses the
whole install ("Packages were downgraded and -y was used without
--allow-downgrades"): a restart was asked for, nothing went in, and it came
back at the next check. Raye Update never goes back to an older version."""
import os

import pytest

from conftest import ru

MESA = "Inst mesa-utils [9.0-1] (9.0-2 Ubuntu:26.04/resolute-updates [amd64])\n"
OLD_PLASMA = ("Inst plasma-workspace [4:6.8.1-1raye2] (4:6.6.4-0raye9 Raye:resolute [amd64])\n"
              "Inst libkworkspace6-6 [4:6.8.1-1raye2] (4:6.6.4-0raye9 Raye:resolute [amd64])\n")
CAUGHT_UP = "Inst plasma-workspace [4:6.8.1-1raye2] (4:6.8.2-1raye1 Raye:resolute [amd64])\n"
MINE = {"plasma-workspace": ("4:6.8.1-1raye2", ""), "libkworkspace6-6": ("4:6.8.1-1raye2", ""),
        "mesa-utils": ("9.0-1", "")}


class Apt:
    """apt with an archive: a package pinned at the version it has is left alone."""

    def __init__(self, offers):
        self.offers, self.calls = offers, []

    def held(self, cmd):
        for a in cmd:
            if a.startswith("Dir::Etc::Preferences="):
                with open(a.split("=", 1)[1]) as f:
                    return f.read()
        return ""

    def run(self, cmd, timeout=3600):
        self.calls.append(list(cmd))
        if cmd[:2] == ["apt-get", "-s"]:
            held = self.held(cmd)
            return 0, "".join(line + "\n" for line in self.offers.splitlines()
                              if f"Package: {line.split()[1]}\n" not in held), ""
        return 0, "", ""


@pytest.fixture
def apt(paths, no_tools, monkeypatch, tmp_path):
    a = Apt(MESA + OLD_PLASMA)
    monkeypatch.setattr(ru, "run", a.run)
    monkeypatch.setattr(ru, "dpkg_installed", lambda path=None: dict(MINE))
    monkeypatch.setattr(ru, "APT_PREFERENCES", str(tmp_path / "preferences"))
    monkeypatch.setattr(ru, "_OLDER_NAMES", [])
    return a


def names(state):
    return [p["name"] for p in state.pending]


def test_an_older_version_is_never_offered(apt):
    st = ru.check(ru.State(), 1000)
    assert names(st) == ["mesa-utils"] and st.count == 1


def test_nothing_but_older_versions_is_up_to_date(apt):
    apt.offers = OLD_PLASMA
    st = ru.check(ru.State(), 1000)
    assert st.pending == [] and st.phase == "idle" and st.error is None


def test_the_install_keeps_the_newer_version(apt):
    # left to apt, the older ones make it refuse the updates beside them too
    ru.check(ru.State(), 1000)
    text = apt.held(ru.apt_opts())
    assert "Package: plasma-workspace\nPin: version 4:6.8.1-1raye2\nPin-Priority: 1001\n" in text
    assert "Package: libkworkspace6-6\n" in text and "mesa-utils" not in text


def test_the_install_in_use_keeps_it_too(apt):
    st = ru.check(ru.State(), 1000)
    assert "Package: plasma-workspace\n" in ru.live_pins(st.pending, offline=set())


def test_the_next_start_still_knows_what_to_keep(apt, monkeypatch):
    # the install at start-up is another process: it reads the state file
    ru.save(ru.check(ru.State(), 1000))
    monkeypatch.setattr(ru, "_OLDER_NAMES", [])
    monkeypatch.setattr(ru, "_HELD", [])
    ru.hold_store_apps(ru.load())
    assert "Package: plasma-workspace\n" in apt.held(ru.apt_opts())


def test_the_update_comes_once_stable_caught_up(apt):
    st = ru.check(ru.State(), 1000)
    apt.offers = CAUGHT_UP
    st = ru.check(st, 2000)
    assert names(st) == ["plasma-workspace"]
    assert "plasma-workspace" not in apt.held(ru.apt_opts())


def test_a_newer_version_found_during_the_download_is_checked_too(apt):
    st = ru.State(pending=[{"name": "gone", "from": "1", "to": "2", "origin": "", "kind": "system"}])
    assert ru.newer_since_the_check(st) is True
    assert names(st) == ["mesa-utils"] and st.keptNewer == ["libkworkspace6-6", "plasma-workspace"]


def test_a_new_package_is_not_an_older_one():
    assert ru.is_older({"name": "a", "from": "", "to": "1.0"}) is False
    assert ru.is_older({"name": "a", "from": "1.0", "to": "1.1"}) is False
    assert ru.is_older({"name": "a", "from": "1.1", "to": "1.1~rc1"}) is True


def test_a_broken_list_in_the_file_is_ignored(apt):
    for bad in ("plasma", [1, None], {"a": 1}):
        ru.hold_store_apps(ru.State(keptNewer=bad))
        assert os.path.exists(ru.PINS_DIR) or ru._HELD == []
