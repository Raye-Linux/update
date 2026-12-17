# SPDX-License-Identifier: GPL-3.0-or-later
"""Apps belong to the Store (owner, 2026-12-17: "chatgpt App 26.1212 ->
26.1215" was installed by Raye Update). Raye Update lists and installs system
packages only: an app (a package from a maker's own repository, or a .deb the
Store installed from extras.json) is left out of its list, held back in its
apt runs, and handed to the Store in state.json (storeApps). Firefox, Raye's
browser from Mozilla's repository, stays a system update."""
import json
import os

import pytest

from conftest import ru

SHELL = {"name": "raye-shell", "from": "1.0.17", "to": "1.0.18", "origin": "Raye:2.0/resolute-dev",
         "kind": "system", "restart": True}
CHATGPT = {"name": "chatgpt", "from": "26.1212.42035", "to": "26.1215.22330",
           "origin": "OpenAI:stable", "kind": "app"}
FIREFOX = {"name": "firefox", "from": "162.0", "to": "162.0.1", "origin": "packages.mozilla.org", "kind": "app"}
FIREFOX_L10N = {"name": "firefox-l10n-fr", "from": "162.0", "to": "162.0.1",
                "origin": "packages.mozilla.org", "kind": "app"}
HEROIC = {"name": "heroic", "from": "2.18.0", "to": "2.19.0", "origin": "", "kind": "system"}


@pytest.fixture
def extras(tmp_path, monkeypatch):
    path = tmp_path / "extras.json"
    path.write_text(json.dumps({"apps": [
        {"id": "com.heroicgameslauncher.hgl", "package": "heroic", "updates": {"github": "x", "asset": "y"}},
        {"id": "com.teamviewer.TeamViewer", "package": "teamviewer"},
        {"id": "org.example.NoPackage"}]}))
    monkeypatch.setattr(ru, "STORE_EXTRAS", str(path))
    return path


def test_an_app_from_a_makers_repository_belongs_to_the_store(extras):
    owned = ru.store_owned_names()
    assert ru.is_store_app(CHATGPT, owned)
    assert not ru.is_store_app(SHELL, owned)


def test_the_stores_own_debs_belong_to_the_store_whatever_their_origin(extras):
    owned = ru.store_owned_names()
    assert owned == {"heroic", "teamviewer"}
    assert ru.is_store_app(HEROIC, owned)
    assert ru.is_store_app(dict(HEROIC, name="teamviewer:amd64"), owned)


def test_firefox_stays_a_system_update(extras):
    owned = ru.store_owned_names()
    assert not ru.is_store_app(FIREFOX, owned)
    assert not ru.is_store_app(FIREFOX_L10N, owned)


@pytest.mark.parametrize("content", [None, "not json", "[]", '{"apps": "x"}', '{"apps": [1, {"package": 3}]}'])
def test_a_missing_or_broken_store_list_only_leaves_the_rule_on_origins(tmp_path, monkeypatch, content):
    path = tmp_path / "extras.json"
    if content is not None:
        path.write_text(content)
    monkeypatch.setattr(ru, "STORE_EXTRAS", str(path))
    assert ru.store_owned_names() == set()
    assert ru.is_store_app(CHATGPT, set())


def test_the_check_lists_system_packages_only_and_hands_apps_to_the_store(paths, extras, monkeypatch):
    monkeypatch.setattr(ru, "list_updates", lambda on_percent=None, timeout=3600: (
        [dict(SHELL), dict(CHATGPT), dict(FIREFOX), dict(HEROIC)], [], ""))
    monkeypatch.setattr(ru, "settle", lambda st, pending, fw, cached=False: ru.ready_key(pending, fw))
    monkeypatch.setattr(ru, "list_firmware", lambda: [])
    monkeypatch.setattr(ru, "bytes_to_download", lambda: 0)
    st = ru.check(ru.State(), now=1000)
    assert [p["name"] for p in st.pending] == ["raye-shell", "firefox"]
    assert st.count == 2
    assert st.storeApps == [
        {"name": "chatgpt", "from": "26.1212.42035", "to": "26.1215.22330", "origin": "OpenAI:stable"},
        {"name": "heroic", "from": "2.18.0", "to": "2.19.0", "origin": ""}]
    saved = json.loads(open(paths["state"]).read()) if os.path.exists(paths["state"]) else None
    ru.save(st)
    assert json.loads(open(paths["state"]).read())["storeApps"][0]["name"] == "chatgpt"


def test_raye_updates_apt_runs_hold_the_store_apps(paths, extras, monkeypatch, tmp_path):
    monkeypatch.setattr(ru, "dpkg_installed", lambda path=None: {
        "chatgpt": ("26.1212.42035", "chatgpt", "26.1212.42035"),
        "teamviewer": ("15.60.3", "teamviewer", "15.60.3")})
    monkeypatch.setattr(ru, "APT_PREFERENCES", str(tmp_path / "no-preferences"))
    st = ru.State(storeApps=[{"name": "chatgpt", "from": "26.1212.42035", "to": "26.1215.22330", "origin": "OpenAI:stable"}])
    ru.hold_store_apps(st)
    opts = ru.apt_opts()
    assert opts[:len(ru.APT_OPTS)] == ru.APT_OPTS
    pref = [o for o in opts if o.startswith("Dir::Etc::Preferences=")][0].split("=", 1)[1]
    text = open(pref).read()
    assert "Package: chatgpt\nPin: version 26.1212.42035\nPin-Priority: 1001" in text
    assert "Package: teamviewer\nPin: version 15.60.3\nPin-Priority: 1001" in text
    # the per-run pins of an install in use keep them held too
    assert "Package: chatgpt\nPin: version 26.1212.42035" in ru.live_pins([dict(SHELL)], base=str(tmp_path / "none"),
                                                                          offline=set())


def test_nothing_held_means_plain_apt(paths, monkeypatch, tmp_path):
    monkeypatch.setattr(ru, "STORE_EXTRAS", str(tmp_path / "none.json"))
    monkeypatch.setattr(ru, "dpkg_installed", lambda path=None: {})
    ru.hold_store_apps(ru.State())
    assert ru.apt_opts() == ru.APT_OPTS


def test_the_look_for_updates_still_sees_the_apps(paths, extras, monkeypatch):
    """Held in the look itself, apps would vanish from storeApps and come
    back in the list the run after."""
    seen = []
    monkeypatch.setattr(ru, "update_lists", lambda on_percent=None, timeout=3600: (0, "", ""))
    monkeypatch.setattr(ru, "configured_sources", lambda: [])
    monkeypatch.setattr(ru, "run", lambda cmd, timeout=3600: seen.append(cmd) or (0, "", ""))
    ru._HELD[:] = ["-o", "Dir::Etc::Preferences=/x"]
    ru.list_updates()
    assert seen and not any("Dir::Etc::Preferences=/x" in c for c in seen[0])


def test_an_app_already_queued_is_dropped_cleanly(paths, extras, monkeypatch):
    """A set from 1.0.12 with chatgpt in it: no "Installing 0 of 1"."""
    st = ru.State(phase="ready", pending=[dict(SHELL), dict(CHATGPT)], count=2, readyId="old")
    assert ru.drop_store_apps(st) is True
    assert [p["name"] for p in st.pending] == ["raye-shell"] and st.count == 1
    assert st.readyId == ru.ready_key(st.pending, st.firmware)
    assert st.storeApps[0]["name"] == "chatgpt"


def test_a_set_of_apps_only_leaves_nothing_to_do(paths, extras, monkeypatch):
    ru.save(ru.State(phase="armed", armed={"then": "restart", "at": 0}, pending=[dict(CHATGPT)], count=1,
                     readyId="old"))
    looked = []
    monkeypatch.setattr(ru, "check", lambda s, now, asked=False: looked.append(1) or s)
    monkeypatch.setattr(ru, "take_check_asked", lambda: False)
    ru.run_auto(ru.load(), "check", 1000)
    after = ru.load()
    assert after.pending == [] and after.armed is None and after.phase == "idle"
    assert looked == [1]


def test_a_store_apps_entry_survives_the_file(paths):
    st = ru.State(storeApps=[{"name": "chatgpt", "from": "1", "to": "2", "origin": "OpenAI:stable"}])
    ru.save(st)
    assert ru.load().storeApps == st.storeApps
    assert not ru.validate(ru.to_json(st))
    assert ru.validate(dict(ru.to_json(st), storeApps="x"))
