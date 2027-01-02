# SPDX-License-Identifier: GPL-3.0-or-later
import os
import sys

import pytest

HERE = os.path.dirname(__file__)
sys.path.insert(0, os.path.join(HERE, "..", "src"))
import raye_update as ru  # noqa: E402

FIXTURES = os.path.join(HERE, "fixtures")


@pytest.fixture(autouse=True)
def quiet_check(monkeypatch, tmp_path):
    """apt-get update goes through run() in the tests, like every other apt call."""
    monkeypatch.setattr(ru, "CHECK_PROGRESS", False)
    # the machine running the tests may have a Raye kernel of its own
    monkeypatch.setattr(ru, "FOLLOW_RAYE_KERNEL", False)
    # dpkg's repair, Raye Update first and the version jump each ask apt
    # more questions: on in tests/test_selfheal.py only
    monkeypatch.setattr(ru, "HEAL", False)
    monkeypatch.setattr(ru, "SELF_FIRST", False)
    monkeypatch.setattr(ru, "JUMP", False)
    # no server is asked whether it answers: on in tests/test_quiet_servers.py only
    monkeypatch.setattr(ru, "ASK_SERVERS", False)
    monkeypatch.setattr(ru, "_QUIET", [None, [], True])
    # never the console of the machine running the tests
    monkeypatch.setattr(ru, "TEXT_TTY", os.devnull)
    # never a timer, a restart flag or a report on the machine running the
    # tests; the report and the restart question are on in their own tests
    monkeypatch.setattr(ru, "SYSTEMD_RUN_DIR", str(tmp_path / "no-systemd"))
    monkeypatch.setattr(ru, "REBOOT_REQUIRED", str(tmp_path / "reboot-required"))
    monkeypatch.setattr(ru, "REBOOT_PKGS", str(tmp_path / "reboot-required.pkgs"))
    monkeypatch.setattr(ru, "DIAGNOSTIC", str(tmp_path / "diagnostic.txt"))
    monkeypatch.setattr(ru, "STARTUP_DONE", str(tmp_path / "startup-install-done"))
    monkeypatch.setattr(ru, "DIAGNOSE", False)
    # the Store's list of the machine running the tests is not read, nothing held
    monkeypatch.setattr(ru, "STORE_EXTRAS", str(tmp_path / "no-extras.json"))
    monkeypatch.setattr(ru, "_HELD", [])
    monkeypatch.setattr(ru, "_HELD_NAMES", [])
    monkeypatch.setattr(ru, "ASK_RESTART", False)
    # a PC that has 4.0: nothing waits for midnight, no server is asked
    monkeypatch.setattr(ru, "OS_RELEASE", os.path.join(FIXTURES, "os-release-4.0"))
    monkeypatch.setattr(ru, "INSIDER_SOURCE", str(tmp_path / "no-insider.sources"))
    monkeypatch.setattr(ru, "NEXT_DIR", str(tmp_path / "release"))
    monkeypatch.setattr(ru, "_NEXT_NAMES", [])
    monkeypatch.setattr(ru, "_NEXT_FOR", [None])
    for name in ("NEXT_READY", "NEXT_INFO", "NEXT_CLOCK", "NEXT_OPENED"):
        monkeypatch.setattr(ru, name, str(tmp_path / "run" / name.lower()))
    monkeypatch.setattr(ru, "ask_server_time", lambda url: None)
    monkeypatch.setattr(ru, "RAYE_IS_SYSTEM", False)


def fixture(name):
    with open(os.path.join(FIXTURES, name)) as f:
        return f.read()


@pytest.fixture
def paths(tmp_path, monkeypatch):
    """State file, /system-update and its target, game flag, all under tmp_path."""
    p = {"state": str(tmp_path / "lib" / "state.json"),
         "link": str(tmp_path / "system-update"),
         "target": str(tmp_path / "lib" / "offline"),
         "game": str(tmp_path / "game-active")}
    monkeypatch.setattr(ru, "STATE", p["state"])
    monkeypatch.setattr(ru, "OFFLINE_LINK", p["link"])
    monkeypatch.setattr(ru, "OFFLINE_TARGET", p["target"])
    monkeypatch.setattr(ru, "GAME_FLAG", p["game"])
    monkeypatch.setattr(ru, "GAME_SESSIONS", str(tmp_path / "user" / "*" / "raye-game-mode" / "active"))
    monkeypatch.setattr(ru, "FIRMWARE_CACHE", str(tmp_path / "firmware"))
    # never the machine's own apt cache
    monkeypatch.setattr(ru, "ARCHIVES", str(tmp_path / "archives"))
    monkeypatch.setattr(ru, "PINS_DIR", str(tmp_path / "run"))
    monkeypatch.setattr(ru, "LIVE_LOCK", str(tmp_path / "run" / "live.lock"))
    monkeypatch.setattr(ru, "SNAPPER_CONFIG", str(tmp_path / "no-snapper"))
    monkeypatch.setattr(ru, "RESTORE_POINT", str(tmp_path / "lib" / "restore-point"))
    p["boot"] = str(tmp_path / "boot")
    monkeypatch.setattr(ru, "BOOT_DIR", p["boot"])
    return p


@pytest.fixture
def no_tools(monkeypatch):
    """Nothing outside runs: records plymouth and power calls instead."""
    calls = {"plymouth": [], "power": [], "run": []}
    monkeypatch.setattr(ru, "plymouth", lambda *a: calls["plymouth"].append(a))
    monkeypatch.setattr(ru, "power", lambda then: calls["power"].append(then))
    # the boot screen is up: nothing is written to the console of the test machine
    monkeypatch.setattr(ru, "plymouth_running", lambda: True)
    return calls
