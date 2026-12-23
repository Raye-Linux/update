# SPDX-License-Identifier: GPL-3.0-or-later
"""Kernel security updates go in with the rest: Ubuntu's through its meta
package, the Raye kernel by name (each of its versions is a new package),
and the old ones left to apt's own rule, which keeps the newest two."""
import pytest

from conftest import ru


def test_ubuntu_kernel_comes_with_the_upgrade():
    # the meta package pulls the new ABI in: --with-new-pkgs is what lets it
    assert ru.upgrade_args([]) == ["upgrade", "--with-new-pkgs"]
    out = ("Inst linux-generic-hwe-26.04 [7.0.0-42.42] (7.0.0-43.43 Ubuntu:26.04/resolute-security [amd64])\n"
           "Inst linux-image-7.0.0-43-generic (7.0.0-43.43 Ubuntu:26.04/resolute-security [amd64])\n")
    kinds = {p["name"]: p["kind"] for p in ru.parse_simulation(out)}
    assert kinds == {"linux-generic-hwe-26.04": "kernel", "linux-image-7.0.0-43-generic": "kernel"}
    assert all(ru.OFFLINE_PACKAGES.match(n) for n in kinds)


def test_newer_raye_kernel_is_added():
    images = ["linux-image-7.0.14-raye"]
    available = ["linux-image-7.0.14-raye", "linux-image-7.0.15-raye", "linux-image-7.0.9-raye",
                 "linux-image-7.0.15-raye-dbg", "linux-headers-7.0.15-raye"]
    assert ru.kernel_followups(images, [], available) == ["linux-image-7.0.15-raye"]
    # its headers too when the old ones are there (DKMS needs them)
    assert ru.kernel_followups(images, ["linux-headers-7.0.14-raye"], available) == \
        ["linux-image-7.0.15-raye", "linux-headers-7.0.15-raye"]
    assert ru.upgrade_args(["linux-image-7.0.15-raye"]) == \
        ["upgrade", "--with-new-pkgs", "linux-image-7.0.15-raye"]


def test_nothing_without_a_raye_kernel_or_a_newer_one():
    assert ru.kernel_followups([], [], ["linux-image-7.0.15-raye"]) == []
    assert ru.kernel_followups(["linux-image-7.0.15-raye"], [], ["linux-image-7.0.15-raye"]) == []
    # numbers, not letters: 7.0.9 is older than 7.0.14
    assert ru.kernel_followups(["linux-image-7.0.14-raye"], [], ["linux-image-7.0.9-raye"]) == []


class Apt:
    def __init__(self, installed, available, installable=True):
        self.installed, self.available, self.calls = installed, available, []
        self.installable = installable

    def run(self, cmd, timeout=0):
        self.calls.append(cmd)
        if cmd[0] == "dpkg-query":
            import fnmatch
            names = [n for n in self.installed if fnmatch.fnmatch(n, cmd[-1])]
            return 0, "".join("%s install ok installed\n" % n for n in names), ""
        if cmd[:2] == ["apt-cache", "show"]:
            return (0 if cmd[2] in self.available else 100), "", ""
        if cmd[:2] == ["apt-cache", "pkgnames"]:
            return 0, "".join(n + "\n" for n in self.available if n.startswith(cmd[2])), ""
        if cmd[0] == "apt-get" and "install" in cmd:
            return (0 if self.installable else 100), "", ""
        return 0, "", ""


def test_reads_the_system(monkeypatch):
    apt = Apt(["linux-image-7.0.14-raye", "linux-image-7.0.0-43-generic"],
              ["linux-image-7.0.14-raye", "linux-image-7.0.16-raye"])
    monkeypatch.setattr(ru, "run", apt.run)
    monkeypatch.setattr(ru, "FOLLOW_RAYE_KERNEL", True)
    assert ru.raye_kernel_followups() == ["linux-image-7.0.16-raye"]
    # published but not installable yet: the upgrade goes on without it
    apt.installable = False
    assert ru.raye_kernel_followups() == []


def test_only_the_kernel_it_named_is_marked_automatic(monkeypatch):
    # named on the command line it would stay "manual" forever; an older one
    # a person installed keeps their mark
    apt = Apt(["linux-image-7.0.14-raye", "linux-image-7.0.16-raye", "linux-headers-7.0.16-raye"], [])
    monkeypatch.setattr(ru, "run", apt.run)
    ru.settle_raye_kernels(["linux-image-7.0.16-raye", "linux-headers-7.0.16-raye"])
    marks = [c for c in apt.calls if c[:2] == ["apt-mark", "auto"]]
    assert marks == [["apt-mark", "auto", "linux-image-7.0.16-raye", "linux-headers-7.0.16-raye"]]
    apt.calls.clear()
    ru.settle_raye_kernels([])
    assert apt.calls == []


MB = 1 << 20


class Boot:
    """/boot with one kernel of 100 MB, and an upgrade that brings the next."""

    def __init__(self, monkeypatch, tmp_path, free, freed=0, new="linux-image-7.3.10-r1-raye"):
        self.free, self.freed, self.cmds = free, freed, []
        for name, size in (("vmlinuz", 20), ("initrd.img", 80)):
            with open(tmp_path / (name + "-7.3.8-r1-raye"), "wb") as f:
                f.truncate(size * MB)
        plan = "".join(f"Inst {n} {o}(2 Raye:4.0/resolute [amd64])\n" for n, o in
                       ((new, ""), ("linux-raye", "[1] "),
                        ("linux-modules-nvidia-595-open-7.3.8-r1-raye", "[1] "), ("raye-base", "[1] ")))
        monkeypatch.setattr(ru, "BOOT_DIR", str(tmp_path))
        monkeypatch.setattr(ru, "free_bytes", lambda path: self.free)
        monkeypatch.setattr(ru, "whole_raye_sources", lambda plan, offline, **k: offline)
        monkeypatch.setattr(ru, "upgrade_verb", lambda: ["upgrade"])

        def run(cmd, timeout=0):
            self.cmds.append(cmd)
            if cmd[0] == ru.KERNEL_CLEAN:
                self.free = self.free and self.free + self.freed
                return 0, "", ""
            return 0, plan if cmd[0] == "apt-get" else "", ""
        monkeypatch.setattr(ru, "run", run)

    def cleaned(self):
        return [ru.KERNEL_CLEAN, "--before-install"] in self.cmds


def test_old_kernels_go_before_a_new_one_comes_in(monkeypatch, tmp_path):
    boot = Boot(monkeypatch, tmp_path, free=150 * MB, freed=300 * MB)
    _plan, held = ru.start_up_holds([])
    assert boot.cleaned()
    assert held == set()


def test_a_kernel_that_does_not_fit_waits_and_the_rest_goes_in(monkeypatch, tmp_path):
    boot = Boot(monkeypatch, tmp_path, free=150 * MB)
    _plan, held = ru.start_up_holds([])
    assert boot.cleaned()
    assert held == {"linux-image-7.3.10-r1-raye", "linux-raye"}


def pending(*names):
    return [{"name": n, "from": o, "to": "2", "origin": "Raye", "kind": "kernel"} for n, o in names]


@pytest.mark.parametrize("others, phase", [((), "error"), ((("raye-base", "1"),), "ready")])
def test_a_person_is_told_when_only_the_kernel_is_left_and_does_not_fit(
        paths, monkeypatch, tmp_path, others, phase):
    # never a restart for an update that cannot go in, again and again
    boot = Boot(monkeypatch, tmp_path, free=2048 * MB)
    monkeypatch.setattr(ru, "why_wait", lambda *a: "")
    monkeypatch.setattr(ru, "free_bytes", lambda path: 50 * MB if path == str(tmp_path) else 9000 * MB)
    monkeypatch.setattr(ru, "bytes_to_download", lambda: 0)
    monkeypatch.setattr(ru, "obsolete_plan", lambda names: [])
    state = ru.State(pending=pending(("linux-image-7.3.10-r1-raye", ""), ("linux-raye", "1"), *others))
    state = ru.download(state)
    assert boot.cleaned()
    assert state.phase == phase
    if phase == "error":
        assert state.error["code"] == "boot-full" and state.error["detail"].startswith("/boot")
        assert not state.needsRestart and state.readyId == ""


@pytest.mark.parametrize("without, phase", [("", "error"), ("Inst raye-base [1] (2 Raye:4.0/resolute [amd64])\n", "ready")])
def test_what_only_comes_with_the_kernel_is_no_reason_to_restart(paths, monkeypatch, tmp_path, without, phase):
    # linux-perf, bpftool and the like come in through Ubuntu's kernel only
    Boot(monkeypatch, tmp_path, free=2048 * MB)
    monkeypatch.setattr(ru, "PINS_DIR", str(tmp_path / "pins"))
    monkeypatch.setattr(ru, "why_wait", lambda *a: "")
    monkeypatch.setattr(ru, "free_bytes", lambda path: 50 * MB if path == str(tmp_path) else 9000 * MB)
    monkeypatch.setattr(ru, "bytes_to_download", lambda: 0)
    monkeypatch.setattr(ru, "obsolete_plan", lambda names: [])
    whole, seen = ru.run, []

    def run(cmd, timeout=0):
        pins = [c.split("=", 1)[1] for c in cmd if c.startswith("Dir::Etc::Preferences=")]
        if not pins:
            return whole(cmd, timeout)
        seen.append(open(pins[0]).read())
        return 0, without, ""
    monkeypatch.setattr(ru, "run", run)
    state = ru.download(ru.State(pending=pending(
        ("linux-image-7.0.0-56-generic", ""), ("linux-generic-hwe-26.04", "1"), ("linux-perf", ""),
        ("libtraceevent1", ""), *((("raye-base", "1"),) if without else ()))))
    assert state.phase == phase
    assert "Package: linux-image-7.0.0-56-generic\nPin: version *\nPin-Priority: -1" in seen[0]
    if phase == "error":
        assert state.error["code"] == "boot-full" and not state.needsRestart and state.readyId == ""


def test_a_download_that_no_longer_fits_stops_being_ready(paths, monkeypatch):
    # marked ready by an earlier version, or /boot filled up since
    plan = pending(("linux-image-7.0.0-56-generic", ""), ("linux-perf", ""))
    monkeypatch.setattr(ru, "list_updates", lambda *a, **k: (plan, [], ""))
    monkeypatch.setattr(ru, "bytes_to_download", lambda: 0)
    monkeypatch.setattr(ru, "nothing_without", lambda plan, held: True)
    for room, key in ((set(), ru.ready_key(plan, [])), ({"linux-image-7.0.0-56-generic"}, "")):
        monkeypatch.setattr(ru, "kernels_without_room", lambda plan: room)
        state = ru.check(ru.State(pending=plan, readyId=ru.ready_key(plan, []), needsRestart=True), firmware=False)
        assert state.readyId == key and state.needsRestart == bool(key)


def test_nothing_is_cleaned_when_no_kernel_comes(monkeypatch, tmp_path):
    boot = Boot(monkeypatch, tmp_path, free=1 * MB, new="mesa-libgallium")
    _plan, held = ru.start_up_holds([])
    assert not boot.cleaned()
    assert held == set()


def test_a_computer_without_the_cleaner_installs_as_before(monkeypatch, tmp_path):
    boot = Boot(monkeypatch, tmp_path, free=None)
    _plan, held = ru.start_up_holds([])
    assert held == set()


def test_unattended_removes_old_kernels():
    import pathlib
    conf = pathlib.Path(__file__).resolve().parents[2] / "iso/packages/raye-base/release/updates/52raye-unattended-upgrades"
    if conf.exists():
        assert 'Unattended-Upgrade::Remove-Unused-Kernel-Packages "true";' in conf.read_text()


def test_what_the_cleaning_says_is_in_the_log(monkeypatch):
    said, asked = [], []
    monkeypatch.setattr(ru, "log", said.append)
    monkeypatch.setattr(ru, "run", lambda cmd, timeout=0: asked.append(cmd) or (0, "raye-kernel-clean: removing A\n", ""))
    ru.clean_kernels("--after-install")
    assert asked == [[ru.KERNEL_CLEAN, "--after-install"]]
    assert said == ["raye-kernel-clean: removing A"]


def test_an_old_kernel_that_went_asks_for_no_restart():
    state = ru.State()
    before = {"/boot/vmlinuz-1": (1, 1), "/boot/vmlinuz-2": (1, 1)}
    assert not ru.restart_reasons(state, before, {"/boot/vmlinuz-2": (1, 1)})
    assert ru.restart_reasons(state, before, {"/boot/vmlinuz-2": (1, 2)})
    assert ru.restart_reasons(state, before, {"/boot/vmlinuz-2": (1, 1), "/boot/vmlinuz-3": (1, 1)})
