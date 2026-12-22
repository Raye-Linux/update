# SPDX-License-Identifier: GPL-3.0-or-later
"""Packages that only take effect at a restart (the shell, the theme, Qt,
Plasma, the kernel...) installed while the PC runs, by whatever tool: the PC
says "Restart to finish updating" until it restarts, never "You're up to
date" (2026-12-16: theme 1.0.18 was installed and nobody was told)."""
import json
import os
import shlex
import subprocess
from pathlib import Path

from conftest import ru

TOP = Path(__file__).resolve().parent.parent
NOTIFY = TOP / "src/raye-update-notify"

STATUS = """Package: raye-shell
Status: install ok installed
Source: raye-theme
Version: 1.0.18

Package: raye-icon-theme
Status: install ok installed
Source: raye-theme
Version: 1.0.18

Package: firefox
Status: install ok installed
Version: 162.0

Package: libqt6core6t64
Status: install ok installed
Source: qt6-base (6.10.2-1)
Version: 6.10.2-1build1

Package: kwin-wayland
Status: install ok installed
Source: kwin
Version: 4:6.6.7-0ubuntu1
"""


def dpkg_log(tmp_path, lines):
    status = tmp_path / "status"
    status.write_text(STATUS)
    log = tmp_path / "dpkg.log"
    log.write_text("".join(line + "\n" for line in lines))
    return str(log), str(status)


SINCE = __import__("time").mktime(__import__("time").strptime("2026-12-16 20:00:00", "%Y-%m-%d %H:%M:%S"))
LOG = [
    "2026-12-16 19:58:00 upgrade kwin-wayland:amd64 4:6.6.6-0ubuntu1 4:6.6.7-0ubuntu1",
    "2026-12-16 19:58:01 upgrade raye-icon-theme:all 1.0.17 1.0.18",
    "2026-12-16 20:05:00 upgrade raye-shell:amd64 1.0.17 1.0.18",
    "2026-12-16 20:05:01 status installed raye-shell:amd64 1.0.18",
    "2026-12-16 20:05:02 upgrade libqt6core6t64:amd64 6.10.1-1 6.10.2-1build1",
    "2026-12-16 20:05:03 upgrade firefox:amd64 161.0 162.0",
]


def test_what_needs_a_restart_and_came_since_the_start_is_found(tmp_path):
    log, status = dpkg_log(tmp_path, LOG)
    names = ru.installed_since_boot(log=log, since=SINCE, installed=ru.dpkg_installed(status))
    # firefox restarts on its own; kwin and the icons are from before the start
    assert names == ["libqt6core6t64", "raye-shell"]


def test_a_whole_raye_source_counts_with_its_shell(tmp_path):
    """The icon theme alone is no reason; with the shell of the same source
    it is part of what the restart finishes."""
    log, status = dpkg_log(tmp_path, ["2026-12-16 20:05:00 upgrade raye-icon-theme:all 1.0.17 1.0.18",
                                      "2026-12-16 20:05:01 upgrade raye-shell:amd64 1.0.17 1.0.18"])
    names = ru.installed_since_boot(log=log, since=SINCE, installed=ru.dpkg_installed(status))
    assert names == ["raye-icon-theme", "raye-shell"]


def test_a_first_install_replaces_nothing_that_runs(tmp_path):
    """A Store app that brings a new Qt or KDE library: nothing loaded changed."""
    log, status = dpkg_log(tmp_path, ["2026-12-16 20:05:00 install libqt6core6t64:amd64 <none> 6.10.2-1build1",
                                      "2026-12-16 20:05:01 status installed libqt6core6t64:amd64 6.10.2-1build1"])
    assert ru.installed_since_boot(log=log, since=SINCE, installed=ru.dpkg_installed(status)) == []


def test_nothing_since_the_start(tmp_path):
    log, status = dpkg_log(tmp_path, LOG[:2])
    assert ru.installed_since_boot(log=log, since=SINCE, installed=ru.dpkg_installed(status)) == []


def test_no_log_no_restart(tmp_path):
    assert ru.installed_since_boot(log=str(tmp_path / "none"), since=SINCE, installed={}) == []


def test_the_start_up_install_that_went_on_to_the_desktop_counts_as_the_restart(tmp_path, monkeypatch):
    """The session starts on the new files: no restart is asked right after
    signing in."""
    done = tmp_path / "startup-install-done"
    flag, pkgs = tmp_path / "reboot-required", tmp_path / "reboot-required.pkgs"
    flag.write_text("x\n")
    pkgs.write_text("raye-shell\n")
    monkeypatch.setattr(ru, "STARTUP_DONE", str(done))
    monkeypatch.setattr(ru, "REBOOT_REQUIRED", str(flag))
    monkeypatch.setattr(ru, "REBOOT_PKGS", str(pkgs))
    ru.startup_install_done(now=SINCE + 600)
    assert not flag.exists() and not pkgs.exists()
    monkeypatch.setattr(ru, "boot_time", lambda stat="/proc/stat": SINCE - 60)
    assert ru.restart_since() == SINCE + 600


def test_the_hook_says_nothing_during_the_start_up_install(monkeypatch):
    monkeypatch.setenv("RAYE_STARTUP_INSTALL", "1")
    monkeypatch.setattr(ru, "installed_since_boot", lambda: __import__("pytest").fail("not during it"))
    assert ru.restart_check() == 0


def test_the_hook_says_nothing_in_a_chroot(monkeypatch):
    monkeypatch.delenv("RAYE_STARTUP_INSTALL", raising=False)
    monkeypatch.setattr(ru, "in_chroot", lambda: True)
    monkeypatch.setattr(ru, "installed_since_boot", lambda: __import__("pytest").fail("not in a chroot"))
    assert ru.restart_check() == 0


def test_boot_time_is_read(tmp_path):
    stat = tmp_path / "stat"
    stat.write_text("cpu  1 2 3\nbtime 1797470100\nprocesses 5\n")
    assert ru.boot_time(str(stat)) == 1797470100


def test_the_restart_is_asked_for_the_way_ubuntu_does(tmp_path):
    flag, pkgs = tmp_path / "reboot-required", tmp_path / "reboot-required.pkgs"
    pkgs.write_text("linux-image-7.0.0-14-generic\n")
    assert ru.ask_for_restart(["raye-shell", "linux-image-7.0.0-14-generic"], str(flag), str(pkgs)) is True
    assert flag.exists()
    assert pkgs.read_text().splitlines() == ["linux-image-7.0.0-14-generic", "raye-shell"]
    assert ru.ask_for_restart([], str(flag), str(pkgs)) is False


def test_restart_check_writes_the_flag(monkeypatch, tmp_path):
    flag, pkgs = tmp_path / "reboot-required", tmp_path / "reboot-required.pkgs"
    monkeypatch.setattr(ru, "REBOOT_REQUIRED", str(flag))
    monkeypatch.setattr(ru, "REBOOT_PKGS", str(pkgs))
    monkeypatch.setattr(ru, "installed_since_boot", lambda: ["raye-shell"])
    monkeypatch.setattr(ru, "in_chroot", lambda: False)
    monkeypatch.delenv("RAYE_STARTUP_INSTALL", raising=False)
    assert ru.restart_check() == 0
    assert flag.exists() and pkgs.read_text() == "raye-shell\n"


def test_restart_check_never_fails(monkeypatch):
    def boom():
        raise OSError("no dpkg")
    monkeypatch.setattr(ru, "installed_since_boot", boom)
    monkeypatch.setattr(ru, "in_chroot", lambda: False)
    monkeypatch.delenv("RAYE_STARTUP_INSTALL", raising=False)
    assert ru.restart_check() == 0


def test_every_dpkg_run_asks_the_question():
    conf = (TOP / "data/80raye-update-restart").read_text()
    assert "DPkg::Post-Invoke" in conf and "restart-check" in conf
    assert "|| true" in conf               # never fails an install
    install = (TOP / "debian/install").read_text()
    assert "data/80raye-update-restart etc/apt/apt.conf.d" in install


def test_the_five_minute_look_starts_only_when_a_restart_can_be_due(tmp_path):
    unit = (TOP / "data/raye-update-restart.service").read_text()
    line = next(l for l in unit.splitlines() if l.startswith("ExecCondition="))
    file = tmp_path / "state.json"
    argv = [str(file) if a == ru.STATE else a for a in shlex.split(line.partition("=")[2])]
    assert str(file) in argv

    def starts():
        done = subprocess.run(argv, capture_output=True, text=True)
        assert done.stdout + done.stderr == ""
        assert done.returncode < 255        # systemd: 1 to 254 skips the unit
        return done.returncode == 0

    def write(**values):
        state = ru.State()
        for name, value in values.items():
            setattr(state, name, value)
        ru.save(state, str(file))

    assert not starts()                     # no file yet
    file.write_text("{not json")
    assert not starts()
    write()
    assert not starts()
    write(phase="ready", readyId="x", pending=[{"name": "armed"}, {"name": "autoRestart"}])
    assert not starts()
    write(phase="armed", readyId="x", armed={"at": 5, "mode": "restart"})
    assert starts()
    write(phase="ready", readyId="x", autoRestart=True)
    assert starts()


def test_each_run_asks_too(paths, monkeypatch):
    """A tool that ran without the hook (a dpkg -i): the next look finds it."""
    monkeypatch.setattr(ru, "ASK_RESTART", True)
    seen = []
    monkeypatch.setattr(ru, "restart_check", lambda: seen.append(1) or 0)
    monkeypatch.setattr(ru, "check", lambda st, now, asked=False: st)
    monkeypatch.setattr(ru, "take_check_asked", lambda: False)
    ru.run_auto(ru.State(), "check", 1000)
    assert seen == [1]


# --- the notice ---------------------------------------------------------------

def run_notify(tmp_path, state, pkgs, answer="later", plasma_rc=0, lang="C.UTF-8"):
    (tmp_path / "state.json").write_text(json.dumps(state))
    flag = tmp_path / "reboot-required"
    if pkgs is not None:
        flag.write_text("*** System restart required ***\n")
        (tmp_path / "reboot-required.pkgs").write_text("".join(p + "\n" for p in pkgs))
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir(exist_ok=True)
    log, calls = tmp_path / "notify.log", tmp_path / "calls.log"
    for name, body in (("notify-send", f'printf "%s\\n" "$@" > {log}\necho {answer}'),
                       ("raye-update", f'echo "raye-update $*" >> {calls}'),
                       ("busctl", f'echo "busctl $*" >> {calls}\n'
                                  f'case "$*" in *org.kde.Shutdown*) exit {plasma_rc};; esac')):
        tool = bin_dir / name
        tool.write_text("#!/bin/sh\n" + body + "\n")
        tool.chmod(0o755)
    boot = tmp_path / "boot_id"
    boot.write_text("b1\n")
    env = dict(os.environ, PATH=f"{bin_dir}:{os.environ['PATH']}", LANG=lang, LANGUAGE="",
               HOME=str(tmp_path), XDG_STATE_HOME=str(tmp_path / "st"),
               RAYE_UPDATE_STATE=str(tmp_path / "state.json"), RAYE_REBOOT_REQUIRED=str(flag),
               RAYE_BOOT_ID=str(boot))
    if log.exists():
        log.unlink()
    if calls.exists():
        calls.unlink()
    subprocess.run(["sh", str(NOTIFY)], env=env, check=True, timeout=30)
    run_notify.calls = calls.read_text().splitlines() if calls.exists() else []
    return log.read_text() if log.exists() else None


IDLE = {"version": 2, "phase": "idle", "pending": [], "lastInstall": None}


def test_installed_updates_that_need_a_restart_ask_for_it(tmp_path):
    out = run_notify(tmp_path, IDLE, ["raye-shell", "raye-theme"], answer="restart")
    assert "Restart to finish updating" in out and "raye-shell, raye-theme" in out
    assert "--action=restart=Restart now" in out
    # nothing to arm: the updates are in, the restart starts them
    assert run_notify.calls == [
        "busctl --user call org.kde.Shutdown /Shutdown org.kde.Shutdown logoutAndReboot"]


def test_asked_once_per_start(tmp_path):
    assert run_notify(tmp_path, IDLE, ["raye-shell"]) is not None
    assert run_notify(tmp_path, IDLE, ["raye-shell"]) is None
    # more came since: asked again
    assert run_notify(tmp_path, IDLE, ["raye-shell", "libqt6core6t64"]) is not None


def test_in_french(tmp_path):
    out = run_notify(tmp_path, IDLE, ["raye-shell"], lang="fr_CA.UTF-8")
    assert "Redémarrez pour terminer la mise à jour" in out


def test_no_flag_no_notice(tmp_path):
    assert run_notify(tmp_path, IDLE, None) is None


def test_a_set_armed_for_the_restart_is_not_told_twice(tmp_path):
    armed = dict(IDLE, phase="armed", armed={"then": "restart", "at": 0})
    assert run_notify(tmp_path, armed, ["raye-shell"]) is None


def test_other_notices_come_first(tmp_path):
    """Updates ready (or waiting) are told as before, the flag set by
    Ubuntu or anyone does not hide them."""
    ready = {"version": 2, "phase": "ready", "needsRestart": False, "readyId": "k",
             "pending": [{"name": "firefox", "to": "162", "restart": False}]}
    waiting = {"version": 2, "phase": "waiting", "waitReason": "metered",
               "pending": [{"name": "firefox", "to": "162", "restart": False}]}
    out = run_notify(tmp_path, waiting, ["raye-shell"])
    assert "waiting to download" in out
    assert run_notify(tmp_path, dict(ready, needsRestart=True,
                      pending=[{"name": "raye-shell", "to": "1.0.18", "restart": True}]),
                      ["raye-shell"]).count("Updates are ready") == 1


def test_installed_and_restart_due_say_restart(tmp_path):
    done = {"version": 2, "phase": "idle", "pending": [],
            "lastInstall": {"time": 1797470215, "count": 4, "ok": True}}
    assert "Restart to finish updating" in run_notify(tmp_path, done, ["raye-shell"])


def test_the_watch_follows_the_flag():
    unit = (TOP / "data/raye-update-notify.path").read_text()
    assert "PathChanged=/run/reboot-required" in unit
    assert "PathChanged=/var/lib/raye-update/state.json" in unit
