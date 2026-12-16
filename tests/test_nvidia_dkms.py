# SPDX-License-Identifier: GPL-3.0-or-later
"""Ubuntu's NVIDIA DKMS package on a PC with the Raye kernel: DKMS cannot
build the driver for a kernel built with Clang, and each update failed on
it ("Bad return status for module build on kernel: 7.0.14-44r4-raye",
nvidia-dkms-620-open left half configured). Raye's own prebuilt modules
take its place before anything else, when the archive has them."""
import pytest

from conftest import ru


SWAP_SIM = ("Remv nvidia-dkms-620-open [620.73.04-0ubuntu0.26.04.1]\n"
            "Inst linux-image-7.3.8-r1-raye (7.3.8-r1 Raye:resolute [amd64])\n"
            "Inst linux-modules-nvidia-620-open-7.3.8-r1-raye (620.73.04-0ubuntu0.26.04.1+raye1 Raye:resolute [amd64])\n"
            "Inst linux-modules-nvidia-620-open-raye (7.3.8-r1 Raye:resolute [amd64])\n"
            "Conf linux-modules-nvidia-620-open-raye (7.3.8-r1 Raye:resolute [amd64])\n")


class Pc:
    """dpkg and apt for the reported PC: the Raye 7.0 kernel, NVIDIA 620
    open with its DKMS package half configured."""

    def __init__(self, status="iF", raye_kernel=True, archive=("620-open",), swap_sim=SWAP_SIM,
                 swap_rc=0):
        self.pkgs = {"nvidia-driver-620-open": "ii", "nvidia-dkms-620-open": status,
                     "linux-image-generic-hwe-26.04": "ii"}
        if raye_kernel:
            self.pkgs["linux-image-7.0.14-44r4-raye"] = "ii"
        self.archive, self.swap_sim, self.swap_rc = archive, swap_sim, swap_rc
        self.calls = []

    @property
    def broken(self):
        return self.pkgs.get("nvidia-dkms-620-open", "ii") != "ii"

    def run(self, cmd, timeout=3600):
        self.calls.append(list(cmd))
        c = [a for a in cmd if a not in ("ionice", "-c2", "-n7")]
        if c[0] == "dpkg-query":
            return 0, "".join(f"{p} {s}\n" for p, s in sorted(self.pkgs.items())), ""
        if c[:2] == ["apt-cache", "show"]:
            name = c[-1]
            ok = any(name == f"linux-modules-nvidia-{b}-raye" for b in self.archive)
            return (0, f"Package: {name}\n", "") if ok else (100, "", "E: No packages found")
        if c[:2] == ["dpkg", "--audit"]:
            return 0, (" nvidia-dkms-620-open\n" if self.broken else ""), ""
        if c[:2] == ["dpkg", "--configure"]:
            # DKMS fails again: the Raye kernel cannot be built for with gcc
            return (1, "", "dpkg: error processing package nvidia-dkms-620-open (--configure):\n"
                    " old nvidia-dkms-620-open package postinst maintainer script subprocess "
                    "returned error exit status 10\n") if self.broken else (0, "", "")
        if c[0] == "apt-get" and "install" in c and any(a.endswith("-raye") for a in c):
            if "-s" in c:
                return 0, self.swap_sim, ""
            if self.swap_rc == 0:
                self.pkgs.pop("nvidia-dkms-620-open", None)
                self.pkgs["linux-modules-nvidia-620-open-raye"] = "ii"
            return self.swap_rc, "", ""
        if c[0] == "apt-get" and "-s" in c and "-f" in c:
            return 0, ("Conf nvidia-dkms-620-open (620.73.04-0ubuntu0.26.04.1)\n" if self.broken else ""), ""
        if c[0] == "apt-get" and "-f" in c:
            return (100, "", "Errors were encountered while processing:\n nvidia-dkms-620-open\n") \
                if self.broken else (0, "", "")
        return 0, "", ""

    def swaps(self, real=True):
        return [c for c in self.calls
                if "apt-get" in c and "install" in c and "linux-modules-nvidia-620-open-raye" in c
                and ("-s" in c) != real]


@pytest.fixture
def journal(tmp_path, monkeypatch):
    d = tmp_path / "updates"
    d.mkdir()
    monkeypatch.setattr(ru, "DPKG_UPDATES", str(d))
    return d


def test_the_reported_pc_gets_the_raye_modules_instead_of_dkms(paths, journal, monkeypatch):
    pc = Pc()
    monkeypatch.setattr(ru, "run", pc.run)
    st = ru.State(phase="idle")
    assert ru.heal(st) is True, st.error
    real = pc.swaps(real=True)
    assert real and "nvidia-dkms-620-open-" in real[0]
    assert "nvidia-dkms-620-open" not in pc.pkgs
    assert st.phase == "idle" and not st.error


def test_the_swap_comes_before_dpkg_configure(paths, journal, monkeypatch):
    # dpkg --configure -a first would only run DKMS into the same wall again
    pc = Pc()
    monkeypatch.setattr(ru, "run", pc.run)
    ru.heal(ru.State())
    first_swap = pc.calls.index(pc.swaps(real=True)[0])
    configures = [i for i, c in enumerate(pc.calls) if "--configure" in c]
    assert all(i > first_swap for i in configures)


def test_a_pc_not_broken_yet_is_swapped_before_the_new_kernel_breaks_it(paths, journal, monkeypatch):
    # the 7.3 kernel's headers would start DKMS on it and fail the update
    pc = Pc(status="ii")
    monkeypatch.setattr(ru, "run", pc.run)
    assert ru.heal(ru.State()) is True
    assert pc.swaps(real=True)


def test_no_swap_without_a_raye_kernel(paths, journal, monkeypatch):
    # on Ubuntu's own kernel DKMS builds with gcc and works
    pc = Pc(status="ii", raye_kernel=False)
    monkeypatch.setattr(ru, "run", pc.run)
    assert ru.heal(ru.State()) is True
    assert not pc.swaps(real=True) and not pc.swaps(real=False)


def test_no_swap_when_raye_has_no_modules_for_that_driver(paths, journal, monkeypatch):
    pc = Pc(archive=("580-open",))
    monkeypatch.setattr(ru, "run", pc.run)
    st = ru.State()
    assert ru.heal(st) is False
    assert not pc.swaps(real=True)
    assert st.error["code"] == "repair-failed" and "nvidia-dkms-620-open" in st.error["detail"]


def test_no_swap_when_it_would_remove_more_than_the_dkms_package(paths, journal, monkeypatch):
    # a driver newer than Raye's modules: apt would take the driver out too
    pc = Pc(status="ii", swap_sim="Remv nvidia-dkms-620-open [x]\nRemv nvidia-driver-620-open [x]\n"
                                  "Inst linux-modules-nvidia-620-open-raye (7.3.8-r1 Raye:resolute [amd64])\n")
    monkeypatch.setattr(ru, "run", pc.run)
    ru.heal(ru.State())
    assert pc.swaps(real=False) and not pc.swaps(real=True)
    assert "nvidia-dkms-620-open" in pc.pkgs


def test_a_failed_swap_falls_back_to_the_usual_repair(paths, journal, monkeypatch):
    pc = Pc(swap_rc=100)
    monkeypatch.setattr(ru, "run", pc.run)
    st = ru.State()
    assert ru.heal(st) is False
    assert any("--configure" in c for c in pc.calls)
    assert "nvidia-dkms-620-open" in st.error["detail"]


@pytest.mark.parametrize("name,branch", [
    ("nvidia-dkms-620-open", "620-open"), ("nvidia-dkms-580", "580"),
    ("nvidia-dkms-580-server-open", "580-server-open"), ("nvidia-dkms-kernel", None),
    ("nvidia-dkms-common", None), ("broadcom-sta-dkms", None)])
def test_the_driver_branch_is_read_from_the_dkms_package(name, branch):
    assert ru.nvidia_dkms_branch(name) == branch


# --- a repair that cannot finish must not keep back the fix ----------------

def _policy(installed, candidate):
    return f"raye-update:\n  Installed: {installed}\n  Candidate: {candidate}\n"


def _rescue_run(calls, installed, candidate, after=None):
    have = [installed]

    def run(cmd, timeout=3600):
        calls.append(list(cmd))
        if cmd[:2] == ["apt-cache", "policy"]:
            return 0, _policy(have[0], candidate), ""
        if "install" in cmd and "raye-update" in cmd and "-s" not in cmd:
            # dpkg fails on the DKMS package, raye-update is in all the same
            have[0] = after or candidate
            return 100, "", "Errors were encountered while processing:\n nvidia-dkms-620-open\n"
        return 0, "", ""
    return run


def test_a_newer_raye_update_installs_even_when_the_repair_fails(paths, monkeypatch):
    calls, started = [], []
    monkeypatch.setattr(ru, "run", _rescue_run(calls, "1.0.9", "1.0.10"))
    monkeypatch.setattr(ru, "version_newer", lambda a, b: (a, b) == ("1.0.10", "1.0.9"))
    monkeypatch.delenv("RAYE_UPDATE_AGAIN", raising=False)
    assert ru.rescue_myself(["raye-update", "auto"],
                            execve=lambda p, argv, env: started.append((argv, env))) is True
    assert any(c[:2] == ["apt-get", "update"] for c in calls)
    assert any("--only-upgrade" in c and "raye-update" in c for c in calls)
    assert started and started[0][0][1:] == ["auto"] and started[0][1]["RAYE_UPDATE_AGAIN"] == "1"


def test_no_rescue_when_raye_update_is_current(paths, monkeypatch):
    calls = []
    monkeypatch.setattr(ru, "run", _rescue_run(calls, "1.0.10", "1.0.10"))
    monkeypatch.setattr(ru, "version_newer", lambda a, b: False)
    monkeypatch.delenv("RAYE_UPDATE_AGAIN", raising=False)
    assert ru.rescue_myself(["raye-update", "auto"], execve=lambda *a: pytest.fail("no")) is False
    assert not any("--only-upgrade" in c for c in calls)


def test_no_rescue_twice(paths, monkeypatch):
    calls = []
    monkeypatch.setattr(ru, "run", _rescue_run(calls, "1.0.9", "1.0.10"))
    monkeypatch.setenv("RAYE_UPDATE_AGAIN", "1")
    assert ru.rescue_myself(["raye-update", "auto"], execve=lambda *a: pytest.fail("no")) is False
    assert calls == []


def test_no_restart_when_the_new_version_did_not_go_in(paths, monkeypatch):
    calls = []
    monkeypatch.setattr(ru, "run", _rescue_run(calls, "1.0.9", "1.0.10", after="1.0.9"))
    monkeypatch.setattr(ru, "version_newer", lambda a, b: (a, b) == ("1.0.10", "1.0.9"))
    monkeypatch.delenv("RAYE_UPDATE_AGAIN", raising=False)
    assert ru.rescue_myself(["raye-update", "auto"], execve=lambda *a: pytest.fail("no")) is False


def test_auto_tries_the_rescue_when_the_repair_fails(paths, monkeypatch):
    monkeypatch.setattr(ru, "HEAL", True)
    monkeypatch.setattr(ru, "SELF_FIRST", True)
    tried = []

    def fail(st):
        ru.set_error(st, "repair-failed", "nvidia-dkms-620-open")
        return False
    monkeypatch.setattr(ru, "heal", fail)
    monkeypatch.setattr(ru, "rescue_myself", lambda *a, **k: tried.append(1) or False)
    monkeypatch.setattr(ru, "check", lambda *a, **k: pytest.fail("no check on a broken dpkg"))
    assert ru.run_auto(ru.State(), "auto", 1000) == 1
    assert tried
