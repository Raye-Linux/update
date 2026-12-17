# SPDX-License-Identifier: GPL-3.0-or-later
""""Restart now" pressed while an install in use ran, and that install took
everything: nothing was left for the start-up, yet the state stayed armed
for ever ("Your PC will update when it restarts", restart after restart;
VM 176, 2026-12-17). Nothing left means nothing armed."""
import os

from conftest import ru
from test_live import apt, downloaded  # noqa: F401 - fixtures


def test_an_install_in_use_that_took_everything_leaves_nothing_armed(apt, no_tools, monkeypatch, paths):
    monkeypatch.setattr(ru.os, "geteuid", lambda: 0)
    monkeypatch.setattr(ru, "system_stopping", lambda: False)
    st = downloaded(apt)
    st.phase = "installing"
    ru.save(st)
    with ru.live_lock():
        assert ru.main(["raye-update", "arm", "--then", "restart", "--now"]) == 0
    # the install in use took the whole set
    st = ru.load()
    st.pending, st.count, st.firmware, st.readyId = [], 0, [], ""
    ru.save(st)
    ru.main(["raye-update", "live-ended"])
    after = ru.load()
    assert after.armed is None and after.phase == "idle"
    assert not os.path.lexists(paths["link"]) and not os.path.exists(paths["target"])
    assert no_tools["power"] == ["restart"]          # the restart that was asked for still happens


def test_a_pc_already_stuck_armed_on_nothing_is_freed_at_its_next_run(paths, monkeypatch):
    st = ru.State(phase="armed", armed={"then": "restart", "at": 0}, pending=[], firmware=[], readyId="")
    ru.save(st)
    looked = []
    monkeypatch.setattr(ru, "check", lambda s, now, asked=False: looked.append(1) or s)
    monkeypatch.setattr(ru, "take_check_asked", lambda: False)
    ru.run_auto(ru.load(), "check", 1000)
    after = ru.load()
    assert after.armed is None and after.phase == "idle"
    assert looked == [1]                               # and it looks for updates again


def test_an_armed_set_with_something_left_stays_armed(paths, monkeypatch):
    p = {"name": "raye-shell", "from": "1.0.17", "to": "1.0.18", "origin": "Raye:2.0/resolute-dev",
         "kind": "system", "restart": True}
    st = ru.State(phase="armed", armed={"then": "restart", "at": 0}, pending=[p], count=1, readyId="k")
    ru.save(st)
    monkeypatch.setattr(ru, "refresh_armed", lambda s, now: s)
    ru.run_auto(ru.load(), "auto", 1000)
    assert ru.load().armed is not None


def test_refresh_that_finds_nothing_left_disarms(paths, monkeypatch):
    p = {"name": "raye-shell", "from": "1.0.17", "to": "1.0.18", "origin": "Raye:2.0/resolute-dev",
         "kind": "system", "restart": True}
    st = ru.State(phase="armed", armed={"then": "restart", "at": 0}, pending=[p], count=1, readyId="k")
    ru.save(st)

    def nothing(s, now, lists_timeout=3600, firmware=True, asked=False):
        s.pending, s.count, s.readyId, s.phase = [], 0, "", "idle"
        return s
    monkeypatch.setattr(ru, "check", nothing)
    monkeypatch.setattr(ru, "split_raye_sources", lambda pending, installed=None: set())
    ru.refresh_armed(ru.load(), 1000)
    after = ru.load()
    assert after.armed is None and after.phase == "idle"
