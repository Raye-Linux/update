# SPDX-License-Identifier: GPL-3.0-or-later
"""Raye 4.0 opens at midnight where the person lives, never by the PC's own
clock, and nothing of it stays behind."""
import datetime
import json
import os
import re
import shutil

import pytest

from conftest import ru

UTC = datetime.timezone.utc


def utc(day, hour, minute=0, second=0):
    year, month = (2026, 12) if day == 31 else (2027, 1)
    return datetime.datetime(year, month, day, hour, minute, second, tzinfo=UTC).timestamp()


SECURITY = "Inst sudo [1.0] (1.1 Ubuntu:26.04/resolute-updates, Ubuntu:26.04/resolute-security [amd64])\n"
SYSTEM = "Inst raye-system [3.9] (4.0 Raye:4.0/resolute [all])\n"
NEW = "Inst raye-firmware (20261124 Raye:4.0/resolute [all])\n"
SELF = "Inst raye-update [3.1.1.1] (3.1.1.2 Raye:4.0/resolute [amd64])\n"


@pytest.fixture
def pc(monkeypatch, paths, tmp_path):
    """A Raye 3.9 PC in Paris, a server clock, and an apt that offers 4.0
    unless its preferences hold the packages."""
    class Pc:
        now, country, server = utc(31, 17), "FR", True
        up = 100.0
        offers = [SECURITY, SYSTEM, NEW]
        last = {}       # what the archive still has of 3.9: name -> line
        calls, missing, metered = [], 0, False

        def zone(self, name):
            target = tmp_path / "localtime"
            if os.path.lexists(target):
                os.unlink(target)
            if name:
                os.symlink(f"/usr/share/zoneinfo/{name}", target)

        def debs(self):
            return sorted(os.path.basename(d) for d in ru.next_debs())
    pc = Pc()
    pc.calls = []
    pc.zone("Europe/Paris")
    (tmp_path / "os-release").write_text('NAME="Raye Linux"\nVERSION_ID="3.9"\n')
    monkeypatch.setattr(ru, "OS_RELEASE", str(tmp_path / "os-release"))
    archives = tmp_path / "archives"
    archives.mkdir()
    pc.archives = archives
    monkeypatch.setattr(ru, "ARCHIVES", str(archives))
    monkeypatch.setattr(ru, "PINS_DIR", str(tmp_path / "pins"))
    monkeypatch.setattr(ru, "LOCALTIME", str(tmp_path / "localtime"))
    monkeypatch.setattr(ru, "since_boot", lambda: pc.up)
    monkeypatch.setattr(ru, "ask_server_time", lambda url: (pc.now, pc.country) if pc.server else None)
    monkeypatch.setattr(ru.time, "time", lambda: pc.now)
    monkeypatch.setattr(ru, "dpkg_installed", lambda *a: {
        "sudo": ("1.0", "sudo", "1.0"), "raye-system": ("3.9", "raye-base", "3.9"),
        "raye-update": ("3.1.1.1", "raye-update", "3.1.1.1")})
    monkeypatch.setattr(ru, "RAYE_IS_SYSTEM", True)
    monkeypatch.setattr(ru, "next_listed", lambda: True)
    monkeypatch.setattr(ru, "battery_level", lambda *a: (True, None))
    monkeypatch.setattr(ru, "is_metered", lambda: pc.metered)
    monkeypatch.setattr(ru, "is_gaming", lambda *a: False)
    monkeypatch.setattr(ru, "list_firmware", lambda: [])
    monkeypatch.setattr(ru, "free_bytes", lambda path: pc.free)
    monkeypatch.setattr(ru, "configured_sources", lambda: ["x"])
    pc.free = 50 << 30

    def preferences(cmd):
        return "".join(open(o.split("=", 1)[1]).read() for o in cmd
                       if o.startswith("Dir::Etc::Preferences="))

    def offered(cmd, line):
        name, text = line.split()[1], preferences(cmd)
        if name in pc.last and f"Package: {name}\nPin: version {ru.LAST_OF_3[name]}\nPin-Priority: 1003\n" in text:
            return pc.last[name]
        return "" if name in held(text) else line

    def held(text):
        return {m[1] for m in re.finditer(r"Package: (\S+)\nPin: version \S+\nPin-Priority: (?:1002|-1)\n", text)}

    def run(cmd, timeout=0):
        pc.calls.append(cmd)
        out = ""
        if cmd[:2] == ["apt-get", "-s"]:
            out = "".join(offered(cmd, line) for line in pc.offers)
        elif "--print-uris" in cmd and pc.missing and f"Dir::Cache::archives={ru.NEXT_DIR}/" in cmd:
            out = f"'http://x/raye-system.deb' raye-system.deb {pc.missing} SHA256:0\n"
        elif "-d" in cmd and f"Dir::Cache::archives={ru.NEXT_DIR}/" in cmd:
            open(os.path.join(ru.NEXT_DIR, "raye-system_4.0_all.deb"), "w").close()
            pc.missing = 0
        return 0, out, ""
    monkeypatch.setattr(ru, "run", run)
    monkeypatch.setattr(ru, "run_with_status", lambda cmd, *a, **k: (pc.calls.append(cmd), (0, ""))[1])
    return pc


def names(state):
    return sorted(p["name"] for p in state.pending)


def look(pc):
    assert ru.run_auto(ru.load(), "auto", pc.now) == 0
    return ru.load()


def prepared(pc):
    look(pc)
    pc.missing = 1000
    ru.prepare_next()
    assert pc.debs() == ["raye-system_4.0_all.deb"]


# --- when it opens ------------------------------------------------------------

@pytest.mark.parametrize("zone,country,opens", [
    ("Pacific/Kiritimati", "KI", utc(31, 10)),          # +14
    ("Asia/Kathmandu", "NP", utc(31, 18, 15)),          # +5:45
    ("Europe/Paris", "FR", utc(31, 23)),
    ("America/New_York", "US", utc(1, 5)),              # -5
    ("America/Los_Angeles", "US", utc(1, 8)),
    ("Pacific/Pago_Pago", "AS", utc(1, 11)),            # -11
    ("Etc/GMT+12", "", utc(1, 12)),                     # nobody lives there: the end
    ("Europe/Paris", "", utc(31, 23)),                  # no country known
    ("Pacific/Kiritimati", "FR", utc(31, 23)),          # set to be early
    ("Asia/Tokyo", "US", utc(1, 10)),                   # the latest of the country (Hawaii)
    ("America/New_York", "FR", utc(1, 5)),              # a journey: the later one
    ("Europe/Brussels", "FR", utc(31, 23)),             # another name, the same midnight
    (None, "FR", utc(1, 0)),                            # no zone: the PC runs on UTC
])
def test_midnight_is_the_one_where_the_person_lives(pc, zone, country, opens):
    pc.zone(zone)
    assert ru.opening_time(country) == opens


def test_no_country_waits_past_noon_utc(pc):
    for country in {l.split()[0] for l in open("/usr/share/zoneinfo/zone.tab") if l[0] != "#"}:
        pc.zone("Etc/GMT+12")
        assert ru.opening_time(country) <= ru.NEXT_END == utc(1, 12)


def test_the_second_it_opens(pc):
    pc.now = utc(31, 22, 59, 59)
    assert ru.next_gate()["open"] is False
    pc.up += 1
    assert ru.next_gate()["open"] is True


def test_the_clock_of_the_pc_opens_nothing(pc, monkeypatch):
    ru.next_gate()
    for wrong in (utc(1, 3), utc(1, 0) + 400 * 86400, 0):
        monkeypatch.setattr(ru.time, "time", lambda: wrong)
        assert ru.next_gate()["open"] is False


def test_asked_once_per_start_and_counted_on_without_a_network(pc):
    ru.next_gate()
    pc.server = False
    pc.up += 6 * 3600
    assert ru.next_gate()["open"] is True


def test_another_start_asks_again(pc, monkeypatch, tmp_path):
    ru.next_gate()
    (tmp_path / "boot").write_text("other\n")
    monkeypatch.setattr(ru, "BOOT_ID", str(tmp_path / "boot"))
    pc.now = utc(1, 9)
    assert ru.next_gate()["open"] is True


def test_no_server_at_all_never_holds_for_good(pc):
    pc.server = False
    pc.now = utc(3, 23)
    assert ru.next_gate()["open"] is False
    pc.now = utc(4, 0)
    assert ru.next_gate()["open"] is True


def test_the_answers_of_the_servers(monkeypatch):
    import email.message
    import io
    import urllib.request
    real = ru.__dict__["ask_server_time"]
    assert real("x") is None                    # conftest: no server in the tests
    source = open(ru.__file__).read()
    space = dict(ru.__dict__)
    exec(source[source.index("def ask_server_time"):source.index("def server_time")], space)
    ask = space["ask_server_time"]

    class Answer(io.BytesIO):
        headers = email.message.Message()
    Answer.headers["Date"] = "Thu, 31 Dec 2026 23:00:00 GMT"
    body = [b"fl=1\nip=192.0.2.1\nts=1798714201.250\nloc=FR\ntls=on\n"]
    monkeypatch.setattr(urllib.request, "urlopen", lambda r, timeout: Answer(body[0]))
    assert ask("https://a/trace") == (1798714201.25, "FR")
    body[0] = b"<html>"
    assert ask("https://a/trace") == (utc(31, 23), "")
    assert ask("https://a/InRelease") == (utc(31, 23), "")

    def refuse(r, timeout):
        raise OSError("no network")
    monkeypatch.setattr(urllib.request, "urlopen", refuse)
    assert ask("https://a/trace") is None


# --- before midnight -----------------------------------------------------------

def test_before_midnight_only_ubuntus_updates_are_offered(pc):
    st = look(pc)
    assert names(st) == ["sudo"] and st.releaseHeld == ["raye-firmware", "raye-system"]
    assert st.phase == "ready" and st.releaseOpen == ""
    pins = open(os.path.join(ru.PINS_DIR, f"store-apps-{os.getpid()}")).read()
    assert "Package: raye-system\nPin: version 3.9\nPin-Priority: 1002\n" in pins
    assert "Package: raye-firmware\nPin: version *\nPin-Priority: -1\n" in pins


def test_nothing_else_to_do_says_up_to_date(pc):
    pc.offers = [SYSTEM, NEW]
    st = look(pc)
    assert (st.phase, st.pending, st.needsRestart, st.readyId, st.totalBytes) == ("idle", [], False, "", 0)


def test_raye_update_itself_never_waits(pc):
    pc.offers = [SELF, SYSTEM]
    assert names(look(pc)) == ["raye-update"]


def test_it_downloads_into_its_own_folder_without_a_word(pc):
    prepared(pc)
    st = ru.load()
    assert names(st) == ["sudo"] and st.phase == "ready"
    assert os.listdir(pc.archives) == []
    assert open(ru.NEXT_READY).read() == "4.0\n"
    info = json.load(open(ru.NEXT_INFO))
    assert info == {"release": "4.0", "ready": True, "open": False, "opensAt": utc(31, 23), "clockOffset": 0}


def test_the_download_takes_no_lock_from_others(pc):
    prepared(pc)
    download = [c for c in pc.calls if "-d" in c and f"Dir::Cache::archives={ru.NEXT_DIR}/" in c]
    assert len(download) == 1 and "Debug::NoLocking=true" in download[0]
    assert not any("Debug::NoLocking=true" in c for c in pc.calls if c is not download[0])
    assert not any("store-apps" in o for o in download[0])


def test_a_metered_network_and_a_full_disk_wait(pc):
    look(pc)
    pc.missing, pc.metered = 1000, True
    ru.prepare_next()
    assert pc.debs() == [] and not os.path.exists(ru.NEXT_READY)
    pc.metered, pc.free = False, 1000
    ru.prepare_next()
    assert pc.debs() == [] and not os.path.exists(ru.NEXT_READY)
    assert ru.load().error is None


def test_a_restart_before_midnight_installs_none_of_it(pc, paths):
    prepared(pc)
    st = ru.load()
    assert ru.arm(st, "restart") == 0
    ru.save(st)
    # the PC comes back after midnight, with the set chosen before
    pc.now, st = utc(1, 3), ru.load()
    ru.hold_store_apps(st)
    pc.calls.clear()
    ru.install_packages(lambda pct: None)
    install = [c for c in pc.calls if "-y" in c and "--no-download" in c]
    assert install and all(any(o.startswith("Dir::Etc::Preferences=") for o in c) for c in install)
    assert os.listdir(pc.archives) == [] and pc.debs() == ["raye-system_4.0_all.deb"]


def test_a_set_chosen_before_midnight_does_not_take_4_in_when_it_opens(pc):
    prepared(pc)
    st = ru.load()
    ru.arm(st, "restart", at=utc(1, 3))
    ru.save(st)
    pc.now, pc.up = utc(1, 1), pc.up + 8 * 3600
    st = look(pc)
    assert st.phase == "armed" and names(st) == ["sudo"]


# --- a PC that has not taken Raye 3.9 yet, with 4.0 on the server ---------------------

SHELL = "Inst raye-shell [1.0.37.1] (1.1.1 Raye:4.0/resolute [amd64])\n"
SHELL_39 = "Inst raye-shell [1.0.37.1] (1.0.37.2 Raye:4.0/resolute [amd64])\n"
GREETING = "Inst raye-new-year (1.0.1 Raye:4.0/resolute [all])\n"


@pytest.fixture
def behind(pc, monkeypatch):
    before = ru.dpkg_installed()
    monkeypatch.setattr(ru, "dpkg_installed", lambda *a: {
        **before, "raye-shell": ("1.0.37.1", "raye-shell", "1.0.37.1")})
    pc.offers, pc.last = [SHELL, SYSTEM, NEW, GREETING], {"raye-shell": SHELL_39}
    return pc


def test_3_9_comes_before_midnight_and_4_does_not(behind):
    st = look(behind)
    assert {p["name"]: p["to"] for p in st.pending} == {"raye-shell": "1.0.37.2", "raye-new-year": "1.0.1"}
    assert "raye-shell" in st.releaseHeld and not ru.offers_next(st)
    assert ru.arm(st, "restart") == 0


def test_3_9_chosen_before_midnight_stays_chosen(behind):
    st = look(behind)
    ru.arm(st, "restart", at=utc(1, 3))
    ru.save(st)
    st = look(behind)
    assert st.phase == "armed" and names(st) == ["raye-new-year", "raye-shell"]
    ru.hold_store_apps(ru.load())
    assert "Package: raye-shell\nPin: version 1.0.37.2\nPin-Priority: 1003\n" in ru.hold_text()


def test_after_midnight_4_comes_without_3_9_first(behind):
    look(behind)
    behind.now, behind.up = utc(1, 0), behind.up + 8 * 3600
    st = look(behind)
    assert {p["name"]: p["to"] for p in st.pending}["raye-shell"] == "1.1.1" and st.releaseHeld == []


def test_3_9_gone_from_the_server_keeps_the_package_as_it_is(behind):
    behind.last = {}
    assert names(look(behind)) == ["raye-new-year"]


def test_the_pins_never_bring_an_older_version():
    def pins(name, version):
        return ru.next_pins([name], {name: (version, name, version)} if version else {})
    assert "1003" in pins("raye-shell", "1.0.37.1") and "Pin: version 1.0.37.1\nPin-Priority: 1002" in \
        pins("raye-shell", "1.0.37.1")
    assert "1003" not in pins("raye-shell", "1.1.0~beta3")
    assert "1003" not in pins("raye-new-year", "1.1") and "Pin: version 1.0*" in pins("raye-new-year", "1.0")
    assert pins("raye-shell", None).index("1003") < pins("raye-shell", None).index("-1")
    assert "1003" not in pins("raye-firmware", None)


def test_what_belongs_to_3_9():
    def waits(name, to):
        return ru.is_next({"name": name, "to": to, "origin": "Raye:4.0/resolute"})
    assert not waits("raye-shell", "1.0.37.2") and waits("raye-shell", "1.1.1")
    assert not waits("raye-new-year", "1.0.1") and waits("raye-new-year", "1.1")
    assert not waits("raye-wine-i386:i386", ru.LAST_OF_3["raye-wine-i386"]) and waits("raye-firmware", "1")


# --- at midnight -----------------------------------------------------------------

def test_at_midnight_it_is_offered_without_a_network(pc):
    prepared(pc)
    pc.server, pc.up, pc.now = False, pc.up + 6 * 3600 + 1, utc(31, 23, 0, 1)
    pc.calls.clear()
    st = look(pc)
    assert names(st) == ["raye-firmware", "raye-system", "sudo"]
    assert (st.phase, st.needsRestart, st.releaseOpen, st.releaseHeld) == ("ready", True, "4.0", [])
    assert os.listdir(pc.archives) == ["raye-system_4.0_all.deb"] and not os.path.exists(ru.NEXT_DIR)
    assert not any(c[:2] == ["apt-get", "update"] for c in pc.calls)
    ru.prepare_next()
    assert json.load(open(ru.NEXT_INFO))["open"] is True and os.path.exists(ru.NEXT_READY)


def test_the_file_calls_the_set_raye_4_and_the_program_keeps_the_version(pc):
    prepared(pc)
    assert ru.arm(ru.load(), "restart") == 0        # before: nothing has that name
    assert all("version" not in p for p in json.load(open(ru.STATE))["pending"])
    pc.offers = [SECURITY, SYSTEM.replace("(4.0 ", "(9.1.1 "), NEW]
    pc.now, pc.up = utc(1, 0), pc.up + 8 * 3600
    st = look(pc)
    row = [p for p in json.load(open(ru.STATE))["pending"] if p["name"] == "raye-system"][0]
    assert (row["to"], row["version"]) == ("4.0", "9.1.1")
    mine = [p for p in st.pending if p["name"] == "raye-system"][0]
    assert mine["to"] == "9.1.1" and "version" not in mine
    # written and read again and again, and by the look that follows
    ru.save(ru.load())
    assert ru.load() == st and look(pc).readyId == st.readyId
    assert ru.arm(ru.load(), "restart") == 0


def test_a_pc_with_4_shows_versions_as_always(pc, tmp_path):
    (tmp_path / "os-release").write_text('VERSION_ID="4.0"\n')
    row = {"name": "raye-system", "from": "1.1.1.1", "to": "1.1.1.2", "origin": "Raye:4.0/resolute"}
    assert ru.with_release_name(row) == row == ru.without_release_name(row)


def test_once_open_it_stays_open(pc):
    prepared(pc)
    pc.now, pc.up = utc(1, 0), pc.up + 8 * 3600
    look(pc)
    pc.now, pc.up = utc(31, 12), 0       # another start, a clock set back
    assert "raye-system" in names(look(pc))


def test_off_at_midnight_offline_then_online(pc, monkeypatch, tmp_path):
    prepared(pc)
    (tmp_path / "boot").write_text("next day\n")
    monkeypatch.setattr(ru, "BOOT_ID", str(tmp_path / "boot"))
    pc.server, pc.now = False, utc(1, 9)
    looks = []
    monkeypatch.setattr(ru, "look_again_in", looks.append)
    ru.prepare_next()
    assert names(look(pc)) == ["sudo"] and looks == [ru.NEXT_OFFLINE_LOOK]
    pc.server = True
    ru.prepare_next()
    assert ["systemctl", "start", "--no-block", "raye-update.service"] in pc.calls
    assert "raye-system" in names(look(pc))


def test_it_never_restarts_by_itself(pc):
    prepared(pc)
    pc.now, pc.up = utc(1, 3), pc.up + 12 * 3600
    st = look(pc)
    st.autoRestart = True
    assert "raye-system" in names(st)
    assert ru.restart_decision(st, pc.now, 3, False) is None
    assert ru.arm(st, "restart", at=pc.now - 1) == 0
    assert ru.restart_decision(st, pc.now, 3, False) == "scheduled"      # a person picked it


def test_the_automatic_restart_works_again_on_4(pc, tmp_path):
    (tmp_path / "os-release").write_text('VERSION_ID="4.0"\n')
    st = ru.State(phase="ready", readyId="x", autoRestart=True,
                  pending=[{"name": "raye-system", "from": "4.0", "to": "4.0.1", "origin": "Raye:4.0/resolute",
                            "kind": "system"}])
    assert ru.restart_decision(st, pc.now, 3, False) == "auto"


# --- who waits ----------------------------------------------------------------------

@pytest.mark.parametrize("version,channel,waits", [
    ("3.0.3", None, True), ("3.9", None, True), ("2.0", None, True), ("4.0", None, False), ("4.0.1", None, False),
    ("3.9", "resolute-public-beta", True), ("3.9", "resolute-beta", True), ("3.9", "resolute-dev", False),
    ("4.0", "resolute-beta", False)])
def test_who_waits(pc, tmp_path, version, channel, waits):
    (tmp_path / "os-release").write_text(f'VERSION_ID="{version}"\n')
    if channel:
        (tmp_path / "no-insider.sources").write_text(f"Types: deb\nSuites: {channel}\n")
    st = look(pc)
    assert ("raye-system" not in names(st)) is waits and "sudo" in names(st)


def beta_pc(pc, monkeypatch, tmp_path, release="1.1.0.1", channel="resolute-beta"):
    before = ru.dpkg_installed()
    monkeypatch.setattr(ru, "dpkg_installed", lambda *a: {
        **before, "raye-release": (release, "raye-base", release)})
    (tmp_path / "os-release").write_text('VERSION_ID="4.0"\n')
    (tmp_path / "no-insider.sources").write_text(f"Types: deb\nSuites: {channel}\n")


@pytest.mark.parametrize("release,channel,waits", [
    ("1.1.0.1", "resolute-beta", True), ("1.1.0.1", "resolute-public-beta", True),
    ("1.1.0", "resolute-beta", True), ("1.1.0.1", "resolute-dev", False), ("1.1.0.1", "resolute", False),
    ("1.1.1.1", "resolute-beta", False), ("1.1.2", "resolute-public-beta", False)])
def test_a_beta_of_4_waits_for_the_release(pc, monkeypatch, tmp_path, release, channel, waits):
    beta_pc(pc, monkeypatch, tmp_path, release, channel)
    st = look(pc)
    assert ("raye-system" not in names(st)) is waits and "sudo" in names(st)


def test_a_beta_of_4_opens_at_midnight_with_the_name(pc, monkeypatch, tmp_path):
    beta_pc(pc, monkeypatch, tmp_path)
    prepared(pc)
    pc.now, pc.up = utc(1, 0), pc.up + 8 * 3600
    st = look(pc)
    assert "raye-system" in names(st) and st.releaseOpen == "4.0"
    row = [p for p in json.load(open(ru.STATE))["pending"] if p["name"] == "raye-system"][0]
    assert row["to"] == "4.0" and row["version"] == "4.0"
    assert ru.arm(ru.load(), "restart") == 0
    ru.save(ru.load())
    assert "raye-system" in names(look(pc))         # chosen now: it stays in


def test_beta_updates_chosen_before_do_not_let_the_release_in(pc, monkeypatch, tmp_path):
    # chosen with the older Raye Update: the set has beta packages, from an archive called 4.0
    beta_pc(pc, monkeypatch, tmp_path)
    own = {"name": "raye-files", "from": "1", "to": "2", "origin": "Raye:4.0/resolute-beta",
           "kind": "system", "restart": True}
    st = ru.State(phase="armed", armed="restart", pending=[own], count=1, readyId="x", needsRestart=True)
    assert ru.offers_next(st) and ru.next_held(st)


def test_a_raye_installed_in_part_opens_nothing(pc, monkeypatch):
    monkeypatch.setattr(ru, "split_raye_sources", lambda pending, installed=None: {"raye-base"} if any(
        ru.is_next(p) for p in pending) else set())
    st = look(pc)
    assert names(st) == ["sudo"] and st.armed is None


def test_a_list_from_an_older_raye_update_cannot_be_chosen_early(pc):
    old = [{"name": "raye-system", "from": "3.9", "to": "4.0", "origin": "Raye:4.0/resolute", "kind": "system"}]
    st = ru.State(phase="ready", readyId="x", pending=old, count=1)
    assert ru.arm(st, "restart") == 3 and st.armed is None
    pc.now, pc.up = utc(31, 23), pc.up + 6 * 3600
    assert ru.arm(st, "restart") == 0


def test_a_restart_chosen_while_it_opens_installs_what_was_on_the_screen(pc, monkeypatch):
    prepared(pc)
    pc.now, pc.up = utc(1, 0), pc.up + 8 * 3600
    real = ru.list_updates

    def pressed(*a, **k):
        st = ru.load()
        assert ru.arm(st, "restart") == 0
        ru.save(st)
        return real(*a, **k)
    monkeypatch.setattr(ru, "list_updates", pressed)
    st = look(pc)
    assert st.phase == "armed" and names(st) == ["sudo"]
    assert st.releaseHeld == ["raye-firmware", "raye-system"]


# --- when it looks again --------------------------------------------------------------

def test_when_it_looks_again(pc):
    gate = {"open": False, "opensAt": 10000.0, "now": 1000.0}
    assert ru.next_look(True, gate) == 9001
    assert all(1800 <= ru.next_look(False, gate) <= 5400 for _ in range(50))
    assert all(1 <= ru.next_look(False, dict(gate, now=9990.0)) <= 311 for _ in range(50))
    late = dict(gate, open=True, now=20000.0)
    assert all(ru.next_look(False, late) >= 1800 for _ in range(50))


def test_after_3_january_it_looks_as_always(pc, monkeypatch):
    looks = []
    monkeypatch.setattr(ru, "look_again_in", looks.append)
    pc.offers, pc.now = [], ru.NEXT_GIVE_UP
    ru.prepare_next()
    assert looks == []


def test_an_opening_that_fails_does_not_start_itself_again(pc, monkeypatch):
    prepared(pc)
    monkeypatch.setattr(ru, "look_again_in", lambda s: None)
    pc.now, pc.up = utc(1, 0), pc.up + 8 * 3600
    pc.calls.clear()
    for _ in range(4):
        ru.prepare_next()
    assert sum(c[:2] == ["systemctl", "start"] for c in pc.calls) == 1


def test_nothing_is_left_on_a_pc_with_4(pc, tmp_path):
    prepared(pc)
    (tmp_path / "os-release").write_text('VERSION_ID="4.0"\n')
    ru.prepare_next()
    assert not os.path.exists(ru.NEXT_DIR)


def test_a_damaged_row_in_the_state_starts_afresh(paths):
    os.makedirs(os.path.dirname(ru.STATE), exist_ok=True)
    with open(ru.STATE, "w") as f:
        json.dump({"version": 2, "pending": ["x"]}, f)
    assert ru.load().pending == []


def test_a_broken_list_in_the_state_is_ignored():
    for bad in (None, 3, [1, None], "x"):
        ru.hold_store_apps(ru.State(releaseHeld=bad))


def test_the_download_and_the_opening_have_their_units():
    here = os.path.join(os.path.dirname(__file__), "..")
    install = open(os.path.join(here, "debian", "install")).read()
    for unit in ("raye-update-release.service", "raye-update-release.timer"):
        assert unit in install and os.path.exists(os.path.join(here, "data", unit))
    assert shutil.which("true")
