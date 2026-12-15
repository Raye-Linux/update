# SPDX-License-Identifier: GPL-3.0-or-later
"""An update cut short (power loss, a time limit on a slow disk) repairs
itself before anything else; Raye Update installs its own fix first; a
version jump takes the packages it replaces; a failure names the package."""
import inspect
import os

import pytest

from conftest import ru


class Apt:
    """dpkg and apt as the commands see them. `fix_sim` is what is left for
    `apt-get -f install` to do; dpkg --configure -a and the real -f install
    clear it unless `stuck`."""

    def __init__(self, audit="", fix_sim="", stuck=False, fix_rc=0):
        self.audit, self.fix_sim, self.stuck, self.fix_rc = audit, fix_sim, stuck, fix_rc
        self.calls = []

    def run(self, cmd, timeout=3600):
        self.calls.append((list(cmd), timeout))
        c = [a for a in cmd if a not in ("ionice", "-c2", "-n7")]
        if c[:2] == ["dpkg", "--audit"]:
            return 0, self.audit, ""
        if c[:2] == ["dpkg", "--configure"]:
            if not self.stuck:
                self.audit = ""
            return 0, "", ""
        if c[0] == "apt-get" and "-s" in c and "-f" in c:
            return 0, self.fix_sim, ""
        if c[0] == "apt-get" and "-f" in c:
            if not self.stuck and self.fix_rc == 0:
                self.fix_sim = ""
            return self.fix_rc, "", "E: Sub-process /usr/bin/dpkg returned an error code (1)"
        return 0, "", ""

    def ran(self, *words):
        return [c for c, _ in self.calls if all(w in c for w in words)]


@pytest.fixture
def journal(tmp_path, monkeypatch):
    d = tmp_path / "updates"
    d.mkdir()
    monkeypatch.setattr(ru, "DPKG_UPDATES", str(d))
    return d


FIX_SIM = "Inst raye-shell [1.0~rc3] (1.0.31 Raye:resolute [all])\nConf raye-shell (1.0.31 Raye:resolute [all])\n"


def test_a_clean_pc_is_left_alone(paths, journal, monkeypatch):
    apt = Apt()
    monkeypatch.setattr(ru, "run", apt.run)
    st = ru.State(phase="idle")
    assert ru.heal(st) is True
    assert not apt.ran("--configure") and not apt.ran("-y", "-f")
    assert st.phase == "idle"


def test_a_dirty_dpkg_journal_is_finished(paths, journal, monkeypatch):
    # "E: dpkg was interrupted": dpkg --audit can say nothing about it
    (journal / "0003").write_text("x")
    apt = Apt()

    def run(cmd, timeout=3600):
        if "--configure" in cmd:
            for f in journal.iterdir():
                f.unlink()
        return apt.run(cmd, timeout)
    monkeypatch.setattr(ru, "run", run)
    st = ru.State(phase="idle")
    assert ru.heal(st) is True
    assert apt.ran("dpkg", "--configure", "-a", "--force-confold")


def test_a_half_configured_pc_is_repaired_with_apt_fix_broken(paths, journal, monkeypatch):
    apt = Apt(audit="The following packages are only half configured:\n raye-shell\n",
              fix_sim=FIX_SIM)
    monkeypatch.setattr(ru, "run", apt.run)
    st = ru.State(phase="idle")
    assert ru.heal(st) is True
    order = [c for c, _ in apt.calls if "--configure" in c or ("-f" in c and "-s" not in c)]
    assert "--configure" in order[0] and "-f" in order[-1]
    assert apt.ran("Dpkg::Options::=--force-confold", "-y", "-f", "install")
    assert st.phase != "error"


def test_the_repair_has_no_time_limit(paths, journal, monkeypatch):
    # a 2013 laptop with a hard disk: killing dpkg half way is what broke it
    apt = Apt(audit=" raye-shell\n", fix_sim=FIX_SIM)
    monkeypatch.setattr(ru, "run", apt.run)
    ru.heal(ru.State())
    for cmd, timeout in apt.calls:
        if "--configure" in cmd or ("-f" in cmd and "-s" not in cmd):
            assert timeout is None


def test_the_repair_never_removes_a_protected_package(paths, journal, monkeypatch):
    apt = Apt(audit=" raye-shell\n", stuck=True,
              fix_sim="Remv raye-desktop [1.0~rc3]\nInst raye-shell (1.0.31 Raye:resolute [all])\n")
    monkeypatch.setattr(ru, "run", apt.run)
    st = ru.State(phase="idle")
    assert ru.heal(st) is False
    assert not apt.ran("-y", "-f", "install")
    assert st.phase == "error" and st.error["code"] == "repair-failed"
    assert "raye-desktop" in st.error["detail"]


def test_a_repair_that_does_not_end_names_the_package(paths, journal, monkeypatch):
    apt = Apt(audit="The following packages are only half configured:\n raye-wine\n",
              fix_sim="Conf raye-wine (11.22-1~raye4 Raye:resolute [amd64])\n", stuck=True, fix_rc=100)
    monkeypatch.setattr(ru, "run", apt.run)
    st = ru.State(phase="idle")
    assert ru.heal(st) is False
    assert st.error["code"] == "repair-failed"
    assert "raye-wine" in st.error["detail"]


def test_the_page_says_it_repairs_while_it_does(paths, journal, monkeypatch):
    seen = []
    apt = Apt(audit=" raye-shell\n", fix_sim=FIX_SIM)
    monkeypatch.setattr(ru, "run", apt.run)
    monkeypatch.setattr(ru, "save_run", lambda st: seen.append(st.phase))
    ru.heal(ru.State(phase="idle"))
    assert "repairing" in seen


def test_auto_repairs_before_it_reads_the_lists(paths, journal, monkeypatch):
    monkeypatch.setattr(ru, "HEAL", True)
    order = []
    monkeypatch.setattr(ru, "heal", lambda st: order.append("heal") or True)
    monkeypatch.setattr(ru, "check", lambda st, now, asked=False: order.append("check") or st)
    monkeypatch.setattr(ru, "take_check_asked", lambda: False)
    ru.run_auto(ru.State(), "check", 1000)
    assert order == ["heal", "check"]


def test_auto_stops_on_a_repair_it_could_not_do(paths, journal, monkeypatch):
    monkeypatch.setattr(ru, "HEAL", True)
    def fail(st):
        ru.set_error(st, "repair-failed", "raye-wine")
        return False
    monkeypatch.setattr(ru, "heal", fail)
    monkeypatch.setattr(ru, "check", lambda *a, **k: pytest.fail("no check on a broken dpkg"))
    assert ru.run_auto(ru.State(), "auto", 1000) == 1
    assert ru.load().error["code"] == "repair-failed"


def test_protected_removal_is_found():
    assert ru.protected_removed("Remv raye-desktop [1.0]\n") == "raye-desktop"
    assert ru.protected_removed("Remv plasma-workspace:amd64 [6.6]\n") == "plasma-workspace"
    assert ru.protected_removed("Remv synaptic [0.91]\nInst raye-shell (2 x [all])\n") == ""


@pytest.mark.parametrize("text,name", [
    ("dpkg: error processing package raye-wine (--configure):\n installed raye-wine package post-installation script subprocess returned error exit status 1\n", "raye-wine"),
    ("Errors were encountered while processing:\n /var/cache/apt/archives/raye-proton_11.14+raye2_amd64.deb\n", "raye-proton"),
    ("Errors were encountered while processing:\n linux-image-7.0.14-44r5-raye\n", "linux-image-7.0.14-44r5-raye"),
    ("E: The package linux-image-7.0.14-44r5-raye needs to be reinstalled, but I can't find an archive for it.\n", "linux-image-7.0.14-44r5-raye"),
    ("E: Could not get lock\n", ""),
])
def test_the_failing_package_is_named(text, name):
    assert ru.failing_package(text) == name


def test_an_install_that_fails_names_the_package(paths, no_tools, monkeypatch):
    from test_install import ready_state
    st = ready_state()
    ru.arm(st, "restart")
    out = "dpkg: error processing package raye-wine (--configure):\n"
    monkeypatch.setattr(ru, "heal", lambda st: True)
    monkeypatch.setattr(ru, "install_packages", lambda *a, **k: (False, out))
    monkeypatch.setattr(ru, "dpkg_half_configured", lambda: False)
    monkeypatch.setattr(ru, "after_install", lambda *a: "continue")
    monkeypatch.setattr(ru, "restore_point_before", lambda now=None: None)
    monkeypatch.setattr(ru, "run", lambda cmd, timeout=3600: (0, "", ""))
    ru.install_offline(st)
    assert st.error == {"code": "package-failed", "detail": "raye-wine"}


def test_an_interrupted_apt_message_is_not_something_went_wrong():
    assert ru.classify_error("E: dpkg was interrupted, you must manually run "
                             "'dpkg --configure -a' to correct the problem.") == "interrupted"


def test_installs_have_no_wall_clock_limit():
    assert inspect.signature(ru.run_with_status).parameters["timeout"].default is None


def test_the_units_give_a_slow_disk_time():
    here = os.path.join(os.path.dirname(__file__), "..", "data")
    for unit in ("raye-update.service", "raye-update-install.service", "raye-update-live@.service"):
        text = open(os.path.join(here, unit)).read()
        limit = [ln.split("=", 1)[1] for ln in text.splitlines() if ln.startswith("TimeoutStartSec=")]
        assert limit == ["infinity"], unit


# --- Raye Update first -------------------------------------------------------

def _pending(*names):
    return [{"name": n, "from": "1.0~rc3", "to": "1.0.9", "origin": "Raye:resolute",
             "kind": "system", "restart": True} for n in names]


def test_raye_update_installs_itself_first_and_starts_again(paths, monkeypatch):
    apt = Apt()
    monkeypatch.setattr(ru, "run", apt.run)
    monkeypatch.delenv("RAYE_UPDATE_AGAIN", raising=False)
    started = []
    st = ru.State(phase="ready", pending=_pending("raye-store", "raye-update"))
    ru.update_myself_first(st, ["raye-update", "auto"],
                           execve=lambda path, argv, env: started.append((path, argv, env)))
    assert apt.ran("install", "--only-upgrade", "raye-update")
    assert started and started[0][1][1:] == ["auto"]
    assert started[0][2]["RAYE_UPDATE_AGAIN"] == "1"


def test_once_started_again_it_does_not_loop(paths, monkeypatch):
    apt = Apt()
    monkeypatch.setattr(ru, "run", apt.run)
    monkeypatch.setenv("RAYE_UPDATE_AGAIN", "1")
    st = ru.State(phase="ready", pending=_pending("raye-update"))
    ru.update_myself_first(st, ["raye-update", "auto"],
                           execve=lambda *a: pytest.fail("not twice"))
    assert not apt.ran("--only-upgrade")


def test_nothing_to_do_when_raye_update_is_current(paths, monkeypatch):
    apt = Apt()
    monkeypatch.setattr(ru, "run", apt.run)
    monkeypatch.delenv("RAYE_UPDATE_AGAIN", raising=False)
    st = ru.State(phase="ready", pending=_pending("raye-store"))
    ru.update_myself_first(st, ["raye-update", "auto"], execve=lambda *a: pytest.fail("no"))
    assert not apt.ran("--only-upgrade")


def test_a_failed_self_install_goes_on_with_the_old_code(paths, monkeypatch):
    def run(cmd, timeout=3600):
        return (100, "", "E: broken") if "--only-upgrade" in cmd else (0, "", "")
    monkeypatch.setattr(ru, "run", run)
    monkeypatch.delenv("RAYE_UPDATE_AGAIN", raising=False)
    st = ru.State(phase="ready", pending=_pending("raye-update"))
    ru.update_myself_first(st, ["raye-update", "auto"], execve=lambda *a: pytest.fail("no"))
    assert st.phase == "ready"


# --- a version jump ----------------------------------------------------------

def _jump(monkeypatch, removes, by_person=()):
    def run(cmd, timeout=3600):
        if "dist-upgrade" in cmd and "-s" in cmd:
            return 0, "".join(f"Remv {n} [1.0~rc3]\n" for n in removes) + \
                "Inst raye-windows-ui [1.0~rc3] (2.0.3 Raye:resolute [all])\n", ""
        return 0, "", ""
    monkeypatch.setattr(ru, "run", run)
    monkeypatch.setattr(ru, "installed_by_a_person", lambda names: set(by_person) & set(names))
    monkeypatch.setattr(ru, "JUMP", True)
    ru._VERB.clear()


def test_a_version_jump_takes_what_replaces_old_packages(monkeypatch):
    _jump(monkeypatch, ["raye-windows-ui-legacy"])
    assert ru.upgrade_args([])[0] == "dist-upgrade"


def test_a_jump_that_removes_a_protected_package_stays_an_upgrade(monkeypatch):
    _jump(monkeypatch, ["raye-shell"])
    assert ru.upgrade_args([])[:2] == ["upgrade", "--with-new-pkgs"]


def test_a_jump_never_removes_what_a_person_installed(monkeypatch):
    _jump(monkeypatch, ["gimp"], by_person=["gimp"])
    assert ru.upgrade_args([])[:2] == ["upgrade", "--with-new-pkgs"]


# --- the PC of the "Wont update." report (Discord #bugs, 2026-12-15) ------------
# firefox-l10n-* at 162.0 need firefox (= 162.0-build1); firefox 161.0.1 is
# installed and its download from packages.mozilla.org was reset half way.
MONO = ("Reading package lists...\nYou might want to run 'apt --fix-broken install' to correct these.\n"
        "Unsatisfied dependencies:\n firefox-l10n-de : Depends: firefox (= 162.0-build1) but 161.0.1-build1 is installed\n"
        "E: Unmet dependencies. Try 'apt --fix-broken install' with no packages (or specify a solution).\n")
MONO_FIX = ("Inst firefox [161.0.1-build1] (162.0-build1 mozilla:mozilla [amd64])\n"
            "Conf firefox (162.0-build1 mozilla:mozilla [amd64])\nConf firefox-l10n-de (162.0-build1 mozilla:mozilla [all])\n")


def test_apts_unmet_dependencies_is_not_something_went_wrong():
    # the old pattern was lowercase: apt's capital U fell through to "unknown"
    assert ru.classify_error(MONO) != "unknown"


def test_the_reported_pc_is_repaired_and_flaky_downloads_are_tried_again(paths, journal, monkeypatch):
    apt = Apt(audit="The following packages have been unpacked but not yet configured:\n firefox-l10n-de\n",
              fix_sim=MONO_FIX)
    apt.stuck = False
    monkeypatch.setattr(ru, "run", apt.run)
    st = ru.State(phase="error", error={"code": "unknown", "detail": MONO})
    assert ru.heal(st) is True
    fix = apt.ran("-y", "-f", "install")
    assert fix and any(a.startswith("Acquire::Retries=") for a in fix[0])
    assert st.phase == "idle" and st.error is None


def test_a_download_that_keeps_failing_names_the_package_and_tries_later(paths, journal, monkeypatch):
    apt = Apt(audit=" firefox-l10n-de\n", fix_sim=MONO_FIX, stuck=True, fix_rc=100)
    monkeypatch.setattr(ru, "run", apt.run)
    st = ru.State(phase="idle")
    assert ru.heal(st) is False
    assert st.error["code"] == "repair-failed" and st.error["detail"] == "firefox"


def test_a_start_up_install_cut_short_whose_link_is_gone_is_finished(paths, journal, monkeypatch):
    # seen on the test PC: the install at start-up was cut twice, the PC then
    # started to the desktop without /system-update and the state said
    # "installing" for ever, so every run left it alone and nothing happened
    monkeypatch.setattr(ru, "HEAL", True)
    order = []
    monkeypatch.setattr(ru, "heal", lambda st: order.append("heal") or True)
    monkeypatch.setattr(ru, "check", lambda st, now, asked=False: order.append("check") or st)
    monkeypatch.setattr(ru, "take_check_asked", lambda: False)
    st = ru.State(phase="installing", armed={"then": "restart", "at": 0}, installAttempts=2)
    assert not os.path.lexists(paths["link"])
    ru.run_auto(st, "auto", 1000)
    assert order == ["heal", "check"]
    assert st.armed is None and st.installAttempts == 0
