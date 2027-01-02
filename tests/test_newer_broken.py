# SPDX-License-Identifier: GPL-3.0-or-later
"""A package whose own script fails each time keeps every update back, also
the newer version of that package that would work: the repair only tried the
old one again. And a press on Try again while the failed try still ends."""
import pytest

from conftest import ru


class Broken:
    """`bad` is installed and its script fails; version 2 works."""

    def __init__(self, candidate="2", removes="", works=True, auto=True):
        self.candidate, self.removes, self.works, self.auto = candidate, removes, works, auto
        self.version, self.calls = "1", []

    def run(self, cmd, timeout=3600):
        c = [a for a in cmd if a not in ru.DISK_FAIR]
        self.calls.append(c)
        half = self.version == "1" or not self.works
        if c[0] == "dpkg-query" and "db:Status-Abbrev" in c[2]:
            return 0, f"good ii \nbad:amd64 {'iF ' if half else 'ii '}\ngone rc \n", ""
        if c[:2] == ["dpkg", "--audit"]:
            return 0, "bad is only half configured\n" if half else "", ""
        if c[:2] == ["apt-cache", "policy"]:
            return 0, f"bad:\n  Installed: {self.version}\n  Candidate: {self.candidate}\n", ""
        if c[:2] == ["dpkg", "--compare-versions"]:
            return (0 if c[2] > c[4] else 1), "", ""
        if c[:2] == ["apt-mark", "showauto"]:      # apt leaves the PC's own architecture out
            return 0, "bad\n" if self.auto else "", ""
        if "--only-upgrade" in c:
            if "-s" in c:
                return 0, self.removes, ""
            self.version = self.candidate
            return (0, "", "") if self.works else (100, "", "dpkg: error processing package bad (--configure):\n")
        return 0, "", ""

    def taken(self):
        return [c for c in self.calls if "--only-upgrade" in c and "-s" not in c]


@pytest.fixture
def pc(paths, tmp_path, monkeypatch):
    (tmp_path / "updates").mkdir()
    monkeypatch.setattr(ru, "DPKG_UPDATES", str(tmp_path / "updates"))

    def make(**how):
        b = Broken(**how)
        monkeypatch.setattr(ru, "run", b.run)
        st = ru.State()
        st.phase, st.error = "error", {"code": "repair-failed", "detail": "bad"}
        return b, st
    return make


def test_the_newer_version_of_the_broken_package_is_taken(pc):
    b, st = pc()
    assert ru.take_newer_broken(st) is True
    (cmd,) = b.taken()
    assert cmd[-1] == "bad:amd64" and "-f" in cmd
    assert st.error is None and st.phase == "idle"
    assert ["apt-mark", "auto", "bad:amd64"] in b.calls      # still not "chosen by the person"


def test_a_package_the_person_chose_stays_chosen(pc):
    b, st = pc(auto=False)
    ru.take_newer_broken(st)
    assert not [c for c in b.calls if c[:2] == ["apt-mark", "auto"]]


def test_nothing_newer_nothing_done(pc):
    b, st = pc(candidate="1")
    assert ru.take_newer_broken(st) is False
    assert b.taken() == [] and st.error["code"] == "repair-failed"


@pytest.mark.parametrize("name", ["raye-desktop", "an-app-of-the-person"])
def test_nothing_is_removed_for_it(pc, name):
    b, st = pc(removes=f"Remv {name} [4.0]\n")
    assert ru.take_newer_broken(st) is False
    assert b.taken() == []


def test_a_newer_version_that_fails_too_is_said(pc):
    b, st = pc(works=False)
    assert ru.take_newer_broken(st) is False
    assert st.error["code"] == "repair-failed" and st.phase == "error"


@pytest.mark.parametrize("code", ["no-internet", "server", "no-space", "boot-full"])
def test_only_for_a_package_that_fails(pc, code):
    b, st = pc()
    st.error = {"code": code, "detail": "bad"}
    assert ru.take_newer_broken(st) is False
    assert b.calls == []


# --- the run around it ------------------------------------------------------------

@pytest.fixture
def auto(paths, monkeypatch, tmp_path):
    """_run_auto with a repair that fails as often as asked; what it wrote."""
    did = []
    monkeypatch.setattr(ru, "HEAL", True)
    monkeypatch.setattr(ru, "SELF_FIRST", True)
    monkeypatch.setattr(ru, "CHECK_ASKED", str(tmp_path / "asked"))

    def heal(state):
        did.append("heal")
        ru.set_error(state, "repair-failed", "bad")
        return False

    def rescue(asked=False):
        did.append("rescue " + ru.load().phase)
        return False
    monkeypatch.setattr(ru, "heal", heal)
    monkeypatch.setattr(ru, "rescue_myself", rescue)
    monkeypatch.setattr(ru, "take_newer_broken", lambda st: False)
    monkeypatch.setattr(ru, "check", lambda st, *a, **k: (did.append(f"check {k['asked']}"), st)[1])
    return did


def press():
    with open(ru.CHECK_ASKED, "w") as f:
        f.write("1\n")


def test_the_page_says_repairing_until_the_last_try_is_over(auto):
    st = ru.State()
    assert ru._run_auto(st, "auto", 0) == 1
    assert auto == ["heal", "rescue repairing"]
    done = ru.load()
    assert done.phase == "error" and done.error["code"] == "repair-failed"


def test_a_press_is_used_up_by_the_try_it_started(auto):
    press()
    ru._run_auto(ru.State(), "auto", 0)
    assert auto.count("heal") == 1 and not ru.take_check_asked()


def test_a_press_during_a_failed_try_gets_its_own(auto, monkeypatch):
    def rescue(asked=False):
        if auto.count("heal") == 1:
            press()                 # systemd joins it to the run that is ending
        return False
    monkeypatch.setattr(ru, "rescue_myself", rescue)
    ru._run_auto(ru.State(), "auto", 0)
    assert auto.count("heal") == 2


def test_presses_do_not_keep_it_running_for_ever(auto, monkeypatch):
    monkeypatch.setattr(ru, "rescue_myself", lambda asked=False: press())
    ru._run_auto(ru.State(), "auto", 0)
    assert auto.count("heal") == ru.ASKED_TRIES


def test_the_check_goes_on_once_the_newer_version_repaired_it(auto, monkeypatch):
    def newer(state):
        state.error, state.phase = None, "idle"
        return True
    monkeypatch.setattr(ru, "take_newer_broken", newer)
    press()
    assert ru._run_auto(ru.State(), "auto", 0) == 0
    assert auto == ["heal", "rescue repairing", "check True"]


def test_a_fault_in_the_last_try_does_not_leave_repairing(auto, monkeypatch):
    def boom(asked=False):
        raise OSError("no such file")
    monkeypatch.setattr(ru, "rescue_myself", boom)
    with pytest.raises(OSError):
        ru._run_auto(ru.State(), "auto", 0)
    assert ru.load().phase == "error" and ru.load().error["code"] == "repair-failed"


@pytest.mark.parametrize("asked", [True, False])
def test_the_newer_raye_update_still_knows_of_the_press(paths, monkeypatch, tmp_path, asked):
    """It starts as a new program in the middle of the run."""
    monkeypatch.setattr(ru, "CHECK_ASKED", str(tmp_path / "asked"))
    monkeypatch.delenv("RAYE_UPDATE_AGAIN", raising=False)
    now = ["1"]
    monkeypatch.setattr(ru, "update_lists", lambda: (0, "", ""))
    monkeypatch.setattr(ru, "_policy_versions", lambda name: (now[0], "2"))
    monkeypatch.setattr(ru, "version_newer", lambda a, b: a > b)

    def run(cmd, timeout=3600):
        now[0] = "2"
        return 0, "", ""
    monkeypatch.setattr(ru, "run", run)
    seen = []
    ru.rescue_myself(["x"], lambda *a: seen.append(ru.take_check_asked()), asked=asked)
    assert seen == [asked]
