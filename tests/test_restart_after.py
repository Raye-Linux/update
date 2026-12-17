# SPDX-License-Identifier: GPL-3.0-or-later
"""Packages that only take effect at a restart (the shell, the theme, Qt,
Plasma, the kernel...) installed while the PC runs, by whatever tool: the PC
says "Restart to finish updating" until it restarts, never "You're up to
date" (2026-12-16: theme 1.0.18 was installed and nobody was told)."""
import json
import os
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


def dpkg_tree(tmp_path, fresh, old, btime):
    info = tmp_path / "info"
    info.mkdir()
    status = tmp_path / "status"
    status.write_text(STATUS)
    for name in fresh:
        p = info / f"{name}.list"
        p.write_text("")
        os.utime(p, (btime + 60, btime + 60))
    for name in old:
        p = info / f"{name}.list"
        p.write_text("")
        os.utime(p, (btime - 60, btime - 60))
    return str(info), str(status)


def test_what_needs_a_restart_and_came_since_the_start_is_found(tmp_path):
    btime = 1_797_000_000
    info, status = dpkg_tree(tmp_path, fresh=["raye-shell", "libqt6core6t64:amd64", "firefox"],
                             old=["kwin-wayland", "raye-icon-theme"], btime=btime)
    names = ru.installed_since_boot(info=info, btime=btime, installed=ru.dpkg_installed(status))
    # firefox restarts on its own; kwin and the icons are from before the start
    assert names == ["libqt6core6t64", "raye-shell"]


def test_a_whole_raye_source_counts_with_its_shell(tmp_path):
    """The icon theme alone is no reason; with the shell of the same source
    it is part of what the restart finishes."""
    btime = 1_797_000_000
    info, status = dpkg_tree(tmp_path, fresh=["raye-icon-theme", "raye-shell"], old=[], btime=btime)
    names = ru.installed_since_boot(info=info, btime=btime, installed=ru.dpkg_installed(status))
    assert names == ["raye-icon-theme", "raye-shell"]


def test_nothing_since_the_start(tmp_path):
    btime = 1_797_000_000
    info, status = dpkg_tree(tmp_path, fresh=["firefox"], old=["raye-shell"], btime=btime)
    assert ru.installed_since_boot(info=info, btime=btime, installed=ru.dpkg_installed(status)) == []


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
    assert ru.restart_check() == 0
    assert flag.exists() and pkgs.read_text() == "raye-shell\n"


def test_restart_check_never_fails(monkeypatch):
    def boom():
        raise OSError("no dpkg")
    monkeypatch.setattr(ru, "installed_since_boot", boom)
    assert ru.restart_check() == 0


def test_every_dpkg_run_asks_the_question():
    conf = (TOP / "data/80raye-update-restart").read_text()
    assert "DPkg::Post-Invoke" in conf and "restart-check" in conf
    assert "|| true" in conf               # never fails an install
    install = (TOP / "debian/install").read_text()
    assert "data/80raye-update-restart etc/apt/apt.conf.d" in install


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


def test_the_watch_follows_the_flag():
    unit = (TOP / "data/raye-update-notify.path").read_text()
    assert "PathChanged=/run/reboot-required" in unit
    assert "PathChanged=/var/lib/raye-update/state.json" in unit
