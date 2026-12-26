# SPDX-License-Identifier: GPL-3.0-or-later
"""Raye Linux 1.0 runs the Raye kernel. The first start after the update
(or any start until it is done) switches: with Secure Boot on, the Raye key
is queued for the firmware and the console shows the six-digit code and the
steps of the blue screen BEFORE the restart; without Secure Boot the kernel
goes in behind the sign-in screen and the next restart is its trial boot. A person away from
the PC is never caught in a loop of restarts: no key within the wait, the
request is withdrawn and the start goes on to the sign-in screen; three
tries at most, then the switch is left to Settings."""
import os
import shlex
import subprocess

import pytest

from conftest import ru


class Setup:
    """raye-kernel-setup, mokutil, nm-online and plymouth as one fake run()."""

    def __init__(self, due="yes", status="not-enrolled", code="042137", enroll_rc=0, key="not-enrolled"):
        self.due, self.status, self.code, self.enroll_rc, self.key = due, status, code, enroll_rc, key
        self.calls = []

    def run(self, cmd, timeout=0):
        self.calls.append(cmd)
        if cmd[:1] == [ru.KERNEL_SETUP]:
            if cmd[1] == "switch-due":
                return {"yes": 0, "restart": 2}.get(self.due, 1), self.due + "\n", ""
            if cmd[1] == "status":
                return 0, (self.key if cmd[2:] == ["key"] else self.status) + "\n", ""
            if cmd[1] == "enroll":
                return self.enroll_rc, (self.code + "\n" if self.code else ""), ""
        return 0, "", ""

    def names(self):
        return [" ".join(c[:2]) for c in self.calls]


@pytest.fixture
def world(tmp_path, monkeypatch, no_tools):
    setup_bin = tmp_path / "raye-kernel-setup"
    setup_bin.write_text("")
    monkeypatch.setattr(ru, "KERNEL_SETUP", str(setup_bin))
    monkeypatch.setattr(ru, "KERNEL_SWITCH_TRIES", str(tmp_path / "lib" / "kernel-switch-tries"))
    monkeypatch.setattr(ru, "plymouth_running", lambda: False)
    shown = []
    monkeypatch.setattr(ru, "show_on_console", lambda text: shown.append(text))
    keys = {"pressed": True, "waited": []}

    def wait_key(seconds):
        keys["waited"].append(seconds)
        return keys["pressed"]
    monkeypatch.setattr(ru, "wait_for_key", wait_key)
    monkeypatch.setattr(ru, "system_language", lambda files=None: "en")
    return {"shown": shown, "keys": keys, "tools": no_tools, "tmp": tmp_path}


def tries(world):
    p = world["tmp"] / "lib" / "kernel-switch-tries"
    return int(p.read_text()) if p.exists() else 0


def test_secure_boot_shows_the_code_then_restarts(world, monkeypatch):
    s = Setup()
    monkeypatch.setattr(ru, "run", s.run)
    assert ru.kernel_switch() == "code"
    assert s.names()[-1] == f"{ru.KERNEL_SETUP} enroll"
    [text] = world["shown"]
    assert "0 4 2 1 3 7" in text
    for words in ("blue screen", "10 seconds", "Enroll MOK", "Continue", "Yes"):
        assert words in text
    # the boot screen goes first, or the console would be drawn under it
    assert ("quit",) in world["tools"]["plymouth"]
    assert world["tools"]["power"] == ["restart"]
    assert tries(world) == 1


@pytest.mark.parametrize("pressed", [True, False])
def test_plymouth_shows_the_code_and_watches_for_a_key(world, monkeypatch, pressed):
    monkeypatch.setattr(ru, "plymouth_running", lambda: True)
    setup = Setup()
    message = f"--text=raye:kernel-code:042137:{ru.KERNEL_KEY_WAIT // 60}"

    waited = []

    def wait_any(seconds):
        assert world["tools"]["plymouth"] == [("display-message", message)]
        waited.append(seconds)
        return pressed

    monkeypatch.setattr(ru, "run", setup.run)
    monkeypatch.setattr(ru, "wait_for_any_key", wait_any)
    assert ru.kernel_switch() == ("code" if pressed else "left")
    assert waited == [ru.KERNEL_KEY_WAIT]
    assert (["mokutil", "--revoke-import"] in setup.calls) == (not pressed)
    assert world["tools"]["power"] == (["restart"] if pressed else [])
    assert ("quit",) not in world["tools"]["plymouth"]
    if pressed:
        assert world["tools"]["plymouth"][-1] == ("display-message", "--text=raye:disk-open")
    if not pressed:
        assert world["tools"]["plymouth"][-2:] == [
            ("hide-message", message), ("display-message", "--text=raye:clear"),
        ]
    assert world["shown"] == []
    assert world["keys"]["waited"] == []


class Watcher:
    """plymouth watch-keystroke: ended with `code`, or still waiting (None)."""
    def __init__(self, code=None):
        self.returncode, self.killed = code, False

    def poll(self):
        return self.returncode

    def kill(self):
        self.killed = True

    def wait(self, timeout=None):
        return self.returncode


@pytest.fixture
def keyboard(monkeypatch):
    """A keyboard the kernel would show: a pipe instead of /dev/input/event*."""
    r, w = os.pipe()
    os.set_blocking(r, False)
    opened = {"n": 0}

    def keyboards(known):
        if "kbd" in known:
            return {}
        opened["n"] += 1
        return {"kbd": r}
    monkeypatch.setattr(ru, "new_keyboards", keyboards)
    yield w
    os.close(w)


def key_event(kind, code, value):
    return ru.INPUT_EVENT.pack(0, 0, kind, code, value)


def test_a_key_counts_while_plymouth_gives_it_to_an_old_question(monkeypatch, keyboard):
    # the TPM opened the disk, plymouth still holds the password question:
    # it takes the key and watch-keystroke never ends
    watcher = Watcher()
    monkeypatch.setattr(ru, "watch_keystroke", lambda: watcher)
    os.write(keyboard, key_event(ru.EV_KEY, 57, 1))
    assert ru.wait_for_any_key(5) is True
    assert watcher.killed


@pytest.mark.parametrize("event", [(4, 4, 57), (0, 0, 0), (1, 57, 0), (1, 57, 2)])
def test_only_a_new_key_press_counts(monkeypatch, keyboard, event):
    # not a scan code, not the end of a report, not a key let go or held since before
    monkeypatch.setattr(ru, "watch_keystroke", Watcher)
    os.write(keyboard, key_event(*event))
    assert ru.wait_for_any_key(0.2) is False


def test_plymouth_alone_is_enough(monkeypatch):
    monkeypatch.setattr(ru, "new_keyboards", lambda known: {})
    monkeypatch.setattr(ru, "watch_keystroke", lambda: Watcher(0))
    assert ru.wait_for_any_key(5) is True


def test_plymouth_gone_is_no_key(monkeypatch):
    monkeypatch.setattr(ru, "new_keyboards", lambda known: {})
    monkeypatch.setattr(ru, "watch_keystroke", lambda: Watcher(1))
    assert ru.wait_for_any_key(0.2) is False
    monkeypatch.setattr(ru, "watch_keystroke", lambda: None)
    assert ru.wait_for_any_key(0.2) is False


def test_a_keyboard_pulled_out_does_not_stop_the_wait(monkeypatch):
    (gone, w), (back, w2) = os.pipe(), os.pipe()
    os.close(w)
    os.set_blocking(back, False)
    fds = [back, gone]
    monkeypatch.setattr(ru, "new_keyboards", lambda known: {} if known or not fds else {"kbd": fds.pop()})
    monkeypatch.setattr(ru, "watch_keystroke", Watcher)
    os.write(w2, key_event(ru.EV_KEY, 28, 1))
    # the same keyboard is plugged in again: its key counts
    assert ru.wait_for_any_key(5) is True
    os.close(w2)


def test_french(world, monkeypatch):
    monkeypatch.setattr(ru, "system_language", lambda files=None: "fr")
    monkeypatch.setattr(ru, "run", Setup().run)
    ru.kernel_switch()
    [text] = world["shown"]
    assert "écran bleu" in text and "Enroll MOK" in text and "0 4 2 1 3 7" in text


def test_nobody_at_the_pc_the_start_goes_on(world, monkeypatch):
    # an update installed at night: no restart loop, no blue screen nobody sees
    world["keys"]["pressed"] = False
    s = Setup()
    monkeypatch.setattr(ru, "run", s.run)
    assert ru.kernel_switch() == "left"
    assert ["mokutil", "--revoke-import"] in s.calls
    assert world["tools"]["power"] == []
    assert tries(world) == 1


def test_three_tries_then_left_to_settings(world, monkeypatch):
    world["keys"]["pressed"] = False
    s = Setup()
    monkeypatch.setattr(ru, "run", s.run)
    for _ in range(3):
        ru.kernel_switch()
    s.calls.clear()
    world["shown"].clear()
    assert ru.kernel_switch() == "given-up"
    assert not any(c[:2] == [ru.KERNEL_SETUP, "enroll"] for c in s.calls)
    assert world["shown"] == []


def test_not_due_nothing_happens(world, monkeypatch):
    s = Setup(due="no")
    monkeypatch.setattr(ru, "run", s.run)
    assert ru.kernel_switch() == "not-due"
    assert s.names() == [f"{ru.KERNEL_SETUP} switch-due"]
    assert world["shown"] == [] and world["tools"]["power"] == [] and tries(world) == 0


def test_no_kernel_setup_nothing_happens(world, monkeypatch):
    os.unlink(ru.KERNEL_SETUP)
    s = Setup()
    monkeypatch.setattr(ru, "run", s.run)
    assert ru.kernel_switch() == "not-due"
    assert s.calls == []


def in_background(s):
    return [c for c in s.calls if c[0] == "systemd-run"]


@pytest.mark.parametrize("status", ["no-secure-boot", "enrolled"])
def test_with_no_code_to_show_the_kernel_goes_in_behind_the_sign_in(world, monkeypatch, status):
    # minutes on a slow disk: the start goes on, and the next restart the
    # person makes tries the new kernel
    s = Setup(status=status, code="")
    monkeypatch.setattr(ru, "run", s.run)
    assert ru.kernel_switch() == "background"
    [cmd] = in_background(s)
    assert "--no-block" in cmd and cmd[-1] == "kernel-switch-install"
    assert "--property=IOSchedulingClass=idle" in cmd
    assert not any(c[0] == "nm-online" for c in s.calls)
    assert world["shown"] == [] and world["tools"]["power"] == []
    # started is not failed: a PC turned off now has used none of its tries
    assert tries(world) == 0


class Install(Setup):
    """The background install: raye-kernel-setup under systemd-inhibit."""

    def __init__(self, preinstall_rc=0, enroll_rc=0, online=True):
        super().__init__(enroll_rc=enroll_rc)
        self.preinstall_rc, self.online = preinstall_rc, online

    def run(self, cmd, timeout=0):
        self.calls.append(cmd)
        if cmd[0] == "systemd-inhibit":
            return (self.preinstall_rc if cmd[-1] == "preinstall" else self.enroll_rc), "", ""
        if cmd[0] == "nm-online":
            return (0 if self.online else 1), "", ""
        return 0, "", ""

    def steps(self):
        return [c[-1] for c in self.calls if c[0] == "systemd-inhibit"]


@pytest.fixture
def free_dpkg(monkeypatch):
    busy = []
    slept = []
    monkeypatch.setattr(ru, "dpkg_busy", lambda: busy.pop(0) if busy else False)
    monkeypatch.setattr(ru.time, "sleep", slept.append)
    return {"busy": busy, "slept": slept}


@pytest.mark.parametrize("preinstall_rc", [0, 1])
def test_the_install_holds_shutdown_and_sleep(world, monkeypatch, free_dpkg, preinstall_rc):
    # preinstall refuses on a PC with an older Raye kernel: enroll does it all
    s = Install(preinstall_rc=preinstall_rc)
    monkeypatch.setattr(ru, "run", s.run)
    assert ru.kernel_switch_install() == "installed"
    assert s.steps() == ["preinstall", "enroll"]
    for cmd in s.calls:
        if cmd[0] == "systemd-inhibit":
            assert "--what=shutdown:sleep" in cmd and "--mode=block" in cmd
            assert cmd[-2] == ru.KERNEL_SETUP
    assert tries(world) == 0 and world["tools"]["power"] == []


def test_it_waits_for_another_install_without_holding_the_pc(world, monkeypatch, free_dpkg):
    free_dpkg["busy"] += [True, True, True]
    s = Install()
    monkeypatch.setattr(ru, "run", s.run)
    assert ru.kernel_switch_install() == "installed"
    assert len(free_dpkg["slept"]) == 3 and s.steps() == ["preinstall", "enroll"]


def test_an_install_that_never_ends_is_not_a_try(world, monkeypatch, free_dpkg):
    monkeypatch.setattr(ru, "dpkg_busy", lambda: True)
    s = Install()
    monkeypatch.setattr(ru, "run", s.run)
    assert ru.kernel_switch_install() == "busy"
    assert s.steps() == [] and tries(world) == 0


@pytest.mark.parametrize("online, busy_after, result, counted", [
    (True, False, "failed", 1),
    (False, False, "offline", 0),
    (True, True, "busy", 0),
])
def test_only_a_real_failure_is_a_try(world, monkeypatch, free_dpkg, online, busy_after, result, counted):
    s = Install(preinstall_rc=1, enroll_rc=1, online=online)
    monkeypatch.setattr(ru, "run", s.run)
    monkeypatch.setattr(ru, "dpkg_busy", lambda: busy_after and "enroll" in s.steps())
    assert ru.kernel_switch_install() == result
    assert tries(world) == counted


def test_the_key_already_in_needs_no_code(world, monkeypatch):
    s = Setup(status="not-enrolled", code="", key="enrolled")
    monkeypatch.setattr(ru, "run", s.run)
    assert ru.kernel_switch() == "background"
    assert len(in_background(s)) == 1


@pytest.mark.parametrize("secure_boot, key, answer", [
    (False, "not-enrolled", "background"), (True, "enrolled", "background"), (True, "not-enrolled", "code")])
def test_a_lost_trial_is_repeated_behind_the_sign_in(world, monkeypatch, secure_boot, key, answer):
    # the code was asked three times before the key went in
    s = Setup(status="failed", key=key)
    whole = s.run

    def run(cmd, timeout=0):
        if cmd[0] == "mokutil":
            return 0, f"SecureBoot {'enabled' if secure_boot else 'disabled'}\n", ""
        return whole(cmd, timeout)
    monkeypatch.setattr(ru, "run", run)
    ru._count_kernel_switch_try(ru.MAX_KERNEL_SWITCH_TRIES)
    assert ru.kernel_switch() == answer


def test_a_failed_enroll_never_stops_the_start(world, monkeypatch):
    s = Setup(enroll_rc=1, code="")
    monkeypatch.setattr(ru, "run", s.run)
    assert ru.kernel_switch() == "failed"
    assert world["tools"]["power"] == [] and tries(world) == 1


def test_main_runs_it_as_root_only(monkeypatch):
    seen = []
    monkeypatch.setattr(ru, "kernel_switch", lambda: seen.append(1) or "not-due")
    monkeypatch.setattr(os, "geteuid", lambda: 0)
    assert ru.main(["raye-update", "kernel-switch"]) == 0 and seen == [1]


def test_main_runs_the_install(monkeypatch):
    seen = []
    monkeypatch.setattr(ru, "kernel_switch_install", lambda: seen.append(1) or "installed")
    monkeypatch.setattr(os, "geteuid", lambda: 0)
    assert ru.main(["raye-update", "kernel-switch-install"]) == 0 and seen == [1]


def test_the_boot_unit_comes_before_the_sign_in_screen():
    unit = open(os.path.join(os.path.dirname(__file__), "..", "data",
                             "raye-update-kernel-switch.service")).read()
    assert "ExecStart=/usr/libexec/raye-update kernel-switch" in unit
    assert "Before=display-manager.service" in unit
    # but not behind raye-kernel-finish, which may install packages
    after = [x for x in unit.splitlines() if x.startswith("After=")]
    assert after and not any("raye-kernel-finish" in x for x in after)
    # never in the live session, never in the start-up that installs updates
    assert "ConditionKernelCommandLine=!boot=casper" in unit
    assert "WantedBy=multi-user.target" in unit
    rules = open(os.path.join(os.path.dirname(__file__), "..", "debian", "rules")).read()
    assert "raye-update-kernel-switch.service" in rules
    install = open(os.path.join(os.path.dirname(__file__), "..", "debian", "install")).read()
    assert "data/raye-update-kernel-switch.service usr/lib/systemd/system" in install


def test_kernel_updates_come_with_linux_raye_once_it_is_published(monkeypatch):
    # By name, a newer Raye kernel would go in before its key is enrolled
    # (a PC of the beta runs a kernel the earlier key signed): once the
    # archive has linux-raye, kernel updates come through it and
    # raye-kernel-setup installs it after the key is in.
    calls = []

    def run(cmd, timeout=0):
        calls.append(cmd)
        if cmd[:3] == ["apt-cache", "show", "linux-raye"]:
            return 0, "Package: linux-raye\n", ""
        if cmd[0] == "dpkg-query":
            return 0, "linux-image-7.0.0-40-raye install ok installed\n", ""
        if cmd[:2] == ["apt-cache", "pkgnames"]:
            return 0, "linux-image-7.0.0-40-raye\nlinux-image-7.0.14-44r4-raye\n", ""
        return 0, "", ""
    monkeypatch.setattr(ru, "run", run)
    monkeypatch.setattr(ru, "FOLLOW_RAYE_KERNEL", True)
    assert ru.raye_kernel_followups() == []


def test_the_kernel_went_in_on_this_start_the_next_restart_tries_it(world, monkeypatch):
    # never a restart in front of the sign-in screen: the person's own next one
    s = Setup(due="restart")
    monkeypatch.setattr(ru, "run", s.run)
    assert ru.kernel_switch() == "trial"
    assert s.names() == [f"{ru.KERNEL_SETUP} switch-due"]
    assert world["shown"] == [] and world["tools"]["power"] == [] and tries(world) == 0


@pytest.mark.parametrize("code, starts", [
    (1, False),         # not due: Raye Update is not started at all
    (0, True),
    (2, True),          # the kernel went in on this start, its trial boot is due
    (126, True),        # the check itself is broken: Raye Update decides
])
def test_the_boot_unit_starts_raye_update_only_when_a_switch_may_be_due(tmp_path, code, starts):
    unit = open(os.path.join(os.path.dirname(__file__), "..", "data",
                             "raye-update-kernel-switch.service")).read()
    [line] = [x for x in unit.splitlines() if x.startswith("ExecCondition=")]
    setup = tmp_path / "setup"
    setup.write_text(f'#!/bin/sh\n[ "$1" = switch-due ] || exit 99\nexit {code}\n')
    setup.chmod(0o755)
    command = line.split("=", 1)[1].replace("$$", "$").replace(ru.KERNEL_SETUP, str(setup))
    # systemd: 0 goes on, 1 to 254 skips the unit without a failure
    assert (subprocess.run(shlex.split(command)).returncode == 0) is starts
