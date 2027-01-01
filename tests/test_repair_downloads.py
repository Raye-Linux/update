# SPDX-License-Identifier: GPL-3.0-or-later
"""A repair that cannot get past one file: a download damaged at its right
size (apt looks only at the size), a server that is away, and a newer Raye
Update that has to come in while other packages are half done."""
import hashlib

import pytest

from conftest import ru

MODULE = "linux-modules-nvidia-620-open-7.3.8-r1-raye"
VERSION = "620.85.02-0ubuntu0.26.04.1+raye1"
GOOD = b"the real module"
PLAN = (f"Inst {MODULE} [620.73.04-0ubuntu0.26.04.1+raye1] ({VERSION} Raye:4.0/resolute [amd64])\n"
        f"Conf {MODULE} ({VERSION} Raye:4.0/resolute [amd64])\n")
AWAY = ("Ign:1 https://dl.rayelinux.com/apt resolute/main amd64 x\n"
        "  Could not connect to dl.rayelinux.com:https:\n"
        f"E: Failed to fetch https://raye-linux.github.io/packages/{MODULE}.deb  404  Not Found\n"
        "E: Unable to fetch some archives, maybe run apt update or try with --fix-missing?\n")
REFUSED = "dpkg: dependency problems prevent configuration of linux-modules-nvidia-620-open-raye:\n" \
          "dpkg: error processing package linux-modules-nvidia-620-open-raye (--configure):\n"


class StuckApt:
    """apt and dpkg on a PC whose module never got in."""

    def __init__(self, archives, away=0, always_fails=False):
        self.archives, self.away, self.always_fails = archives, away, always_fails
        self.whole, self.calls = False, []

    @property
    def file(self):
        return self.archives / f"{MODULE}_{VERSION}_amd64.deb"

    def run(self, cmd, timeout=3600):
        c = [a for a in cmd if a not in ru.DISK_FAIR]
        self.calls.append(c)
        if c[:2] == ["dpkg", "--audit"]:
            return 0, "" if self.whole else "unpacked but not yet configured\n", ""
        if c[:2] == ["dpkg", "--configure"]:
            return (0, "", "") if self.whole else (1, "", REFUSED)
        if c[:2] == ["apt-cache", "show"]:
            return 0, f"Package: {MODULE}\nVersion: {VERSION}\nSHA256: {hashlib.sha256(GOOD).hexdigest()}\n", ""
        if c[0] == "apt-get" and "-f" in c:
            return self.fix("-s" in c)
        return 0, "", ""

    def fix(self, simulated):
        if simulated:
            return 0, "" if self.whole else PLAN, ""
        if not self.file.exists():
            if self.away:
                self.away -= 1
                return 100, "", AWAY
            self.file.write_bytes(GOOD)
        if self.file.read_bytes() != GOOD or self.always_fails:
            return 100, "", f"dpkg: error processing archive /tmp/x/{self.file.name} (--unpack):\n"
        self.whole = True
        return 0, "", ""

    def repairs(self):
        return [c for c in self.calls if c[0] == "apt-get" and "-f" in c and "-s" not in c]


@pytest.fixture
def stuck(tmp_path, paths, monkeypatch):
    def make(**how):
        for name in ("updates", "archives"):
            (tmp_path / name).mkdir()
        monkeypatch.setattr(ru, "DPKG_UPDATES", str(tmp_path / "updates"))
        monkeypatch.setattr(ru, "ARCHIVES", str(tmp_path / "archives"))
        monkeypatch.setattr(ru.time, "sleep", waits.append)
        apt = StuckApt(tmp_path / "archives", **how)
        monkeypatch.setattr(ru, "run", apt.run)
        return apt
    waits = []
    make.waits = waits
    return make


def test_a_damaged_download_is_fetched_again(stuck):
    apt = stuck()
    apt.file.write_bytes(b"\0" * len(GOOD))
    st = ru.State(phase="error", error={"code": "repair-failed", "detail": MODULE})
    assert ru.heal(st) is True
    assert st.error is None and apt.file.read_bytes() == GOOD
    assert len(apt.repairs()) == 1


def test_only_the_damaged_file_goes(stuck):
    apt = stuck()
    apt.file.write_bytes(GOOD)
    other = apt.archives / "raye-shell_1.0_amd64.deb"
    other.write_bytes(b"not in the repair")
    inode = apt.file.stat().st_ino
    ru.heal(ru.State())
    assert other.exists() and apt.file.stat().st_ino == inode


def test_a_file_without_a_known_sum_stays(stuck, monkeypatch):
    apt = stuck()
    apt.file.write_bytes(b"from a source without sums")
    monkeypatch.setattr(ru, "run", lambda cmd, timeout=3600: (0, "", ""))
    assert ru.drop_damaged(PLAN) == [] and apt.file.exists()


def test_the_name_of_a_file_with_an_epoch(stuck):
    stuck()
    plan = "Inst libx:i386 [1:1] (2:3.0-1 Ubuntu:26.04/resolute [i386])\n"
    assert ru.planned_files(plan) == [("libx:i386", "2:3.0-1", "libx_2%3a3.0-1_i386.deb")]


def test_a_server_away_for_a_moment_is_asked_again(stuck):
    apt = stuck(away=1)
    assert ru.heal(ru.State()) is True
    assert len(apt.repairs()) == 2 and len(stuck.waits) == 1


def test_a_server_that_stays_away_is_named_as_the_reason(stuck):
    apt = stuck(away=99)
    st = ru.State()
    assert ru.heal(st) is False
    assert st.error == {"code": "no-internet", "detail": MODULE}
    assert len(apt.repairs()) == 1 + len(ru.REPAIR_WAITS)


def test_a_package_that_fails_is_still_named_and_tried_once(stuck):
    apt = stuck(always_fails=True)
    st = ru.State()
    assert ru.heal(st) is False
    assert st.error == {"code": "repair-failed", "detail": MODULE}
    assert len(apt.repairs()) == 1 and stuck.waits == []


def test_a_repair_waits_longer_for_the_server_than_a_normal_update(stuck):
    apt = stuck()
    ru.heal(ru.State())
    assert "Acquire::https::Timeout=60" in apt.repairs()[0]
    assert not [o for o in ru.apt_opts() if "Timeout" in o and "Acquire" in o]


# --- the newer Raye Update ----------------------------------------------------

class RescueApt:
    """apt refuses to install anything; dpkg takes one file."""

    def __init__(self, depends="python3, raye-release (>= 1.0)", have=None):
        self.depends, self.version, self.calls = depends, "3.1.1.5", []
        self.have = {"python3": "3.14", "raye-release": "1.1"} if have is None else have

    def run(self, cmd, timeout=3600):
        c = [a for a in cmd if a not in ru.DISK_FAIR]
        self.calls.append((c, timeout))
        if c[:2] == ["apt-cache", "policy"]:
            return 0, f"raye-update:\n  Installed: {self.version}\n  Candidate: 3.1.1.6\n", ""
        if c[0] == "apt-get" and "install" in c:
            return 100, "", "E: Unmet dependencies. Try 'apt --fix-broken install'\n"
        if c[0] == "apt-get" and "download" in c:
            return 0, "", ""
        if c[:2] == ["dpkg-deb", "-f"]:
            return 0, f"Pre-Depends: \nDepends: {self.depends}\n", ""
        if c[0] == "dpkg-query":
            v = self.have.get(c[-1])
            return (0, f"ii  {v}\n", "") if v else (1, "", "no packages found")
        if c[:2] == ["dpkg", "--compare-versions"]:
            return (0 if (c[2], c[4]) != ("1.1", "9") else 1), "", ""
        if c[:2] == ["dpkg", "-i"]:
            self.version = "3.1.1.6"
        return 0, "", ""

    def dpkg(self):
        return [(c, t) for c, t in self.calls if c[:2] == ["dpkg", "-i"]]


@pytest.fixture
def rescue(tmp_path, paths, monkeypatch):
    def go(apt):
        folder = tmp_path / "rescue"
        monkeypatch.setattr(ru, "RESCUE_DIR", str(folder))
        monkeypatch.delenv("RAYE_UPDATE_AGAIN", raising=False)
        monkeypatch.setattr(ru, "update_lists", lambda *a, **k: (0, "", ""))

        def run(cmd, timeout=3600):
            if "download" in cmd:
                (folder / "raye-update_3.1.1.6_amd64.deb").write_bytes(b"x")
            return apt.run(cmd, timeout)
        monkeypatch.setattr(ru, "run", run)
        started = []
        done = ru.rescue_myself(["raye-update", "auto"], lambda *a: started.append(a))
        return done, started
    return go


def test_the_newer_raye_update_comes_in_while_apt_refuses(rescue):
    apt = RescueApt()
    done, started = rescue(apt)
    assert done is True and len(started) == 1
    (cmd, timeout), = apt.dpkg()
    assert timeout is None and not [a for a in cmd if "force-" in a and "conf" not in a]


@pytest.mark.parametrize("depends", ["python3, missing-one", "python3, raye-release (>= 9)"])
def test_a_raye_update_that_needs_more_is_not_half_installed(rescue, depends):
    apt = RescueApt(depends)
    assert rescue(apt) == (False, [])
    assert apt.dpkg() == []


def test_one_of_two_alternatives_is_enough(rescue):
    assert rescue(RescueApt("missing-one | python3"))[0] is True


def test_a_package_cut_while_unpacking_whose_file_cannot_come(stuck, monkeypatch):
    apt = stuck()

    def run(cmd, timeout=3600):
        c = [a for a in cmd if a not in ru.DISK_FAIR]
        if c[0] == "dpkg-query":
            return 0, f"{MODULE} reinstreq\n", ""
        if "--reinstall" in c:
            return (0, PLAN, "") if "-s" in c else (100, "", AWAY)
        if c[0] == "apt-get" and "-f" in c:
            return (0, "", "") if "-s" in c else (100, "", "")
        return apt.run(cmd, timeout)
    monkeypatch.setattr(ru, "run", run)
    st = ru.State()
    assert ru.heal(st) is False
    assert st.error["code"] == "no-internet"


def test_a_cut_package_apt_could_only_install_after_the_rest(stuck, monkeypatch):
    """apt refuses to install the cut package again while others miss their
    dependencies; -f install brings those in, and then it can."""
    apt = stuck()
    now = {"rest": False, "cut": True}

    def run(cmd, timeout=3600):
        c = [a for a in cmd if a not in ru.DISK_FAIR]
        apt.calls.append(c)
        if c[0] == "dpkg-query":
            return 0, f"{MODULE} reinstreq\n" if now["cut"] else "", ""
        if c[:2] == ["dpkg", "--audit"]:
            return 0, "half\n" if now["cut"] else "", ""
        if "--reinstall" in c:
            if not now["rest"]:
                return 100, "", "E: Unmet dependencies.\n"
            now["cut"] = now["cut"] and "-s" in c
            return 0, "", ""
        if c[0] == "apt-get" and "-f" in c:
            if "-s" in c:
                return 0, "" if now["rest"] else PLAN, ""
            now["rest"] = True
            return 100, "", f"dpkg: error processing package {MODULE} (--configure):\n"
        return 0, "", ""
    monkeypatch.setattr(ru, "run", run)
    st = ru.State()
    assert ru.heal(st) is True and st.error is None


@pytest.mark.parametrize("second, fix, code", [
    ("E: Unmet dependencies.\n", (0, ""), "no-internet"),       # only the second try to install it asks the server
    (AWAY, (100, REFUSED), "repair-failed"),                     # the server came back, a package fails
])
def test_the_reason_is_the_one_of_the_last_try(stuck, monkeypatch, second, fix, code):
    apt = stuck()
    tries = [second, AWAY if code == "no-internet" else ""]

    def run(cmd, timeout=3600):
        c = [a for a in cmd if a not in ru.DISK_FAIR]
        if c[0] == "dpkg-query":
            return 0, f"{MODULE} reinstreq\n", ""
        if "--reinstall" in c:
            if "-s" in c:
                return 0, "", ""
            said = tries.pop(0)
            return (100, "", said) if said else (0, "", "")
        if c[0] == "apt-get" and "-f" in c and "-s" not in c:
            return fix[0], "", fix[1]
        return apt.run(cmd, timeout)
    monkeypatch.setattr(ru, "run", run)
    st = ru.State()
    assert ru.heal(st) is False
    assert st.error["code"] == code


def test_a_rescue_without_room_for_its_folder_ends_quietly(rescue, monkeypatch):
    def full(*a, **k):
        raise OSError(28, "No space left on device")
    monkeypatch.setattr(ru.os, "makedirs", full)
    assert rescue(RescueApt()) == (False, [])
