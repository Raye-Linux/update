"""One plain reason when nothing went in: the disk is full, or the small
part that starts the PC (/boot) is."""
import pytest

import raye_update as ru
from test_install import offline, ready_state  # noqa: F401 (a fixture)
from test_live import apt, downloaded  # noqa: F401 (a fixture)
from test_selfheal import Apt

FULL = "No space left on device"
# what dpkg and the initramfs said on a PC whose /boot was filled up (2026-12-24)
DPKG = ("dpkg: error processing archive /var/cache/apt/archives/linux-image-7.3.0-23-generic_7.3.0-23.23~26.04.1_amd64.deb (--unpack):\n"
        " cannot copy extracted data for './boot/vmlinuz-7.3.0-23-generic' to '/boot/vmlinuz-7.3.0-23-generic.dpkg-new': "
        f"failed to write ({FULL})\n")
INITRD = ("update-initramfs: Generating /boot/initrd.img-7.3.0-23-generic\n"
          f"3cpio: Error: Failed to create 'cpio on stdout': {FULL} (os error 28)\n"
          "E: mkinitramfs failure 3cpio 1\n"
          "update-initramfs: failed for /boot/initrd.img-7.3.0-23-generic with 1.\n"
          "dpkg: error processing package linux-image-7.3.0-23-generic (--configure):\n")
DISK = ("dpkg: error processing archive /var/cache/apt/archives/raye-wine_11_amd64.deb (--unpack):\n"
        f" cannot copy extracted data for './usr/lib/a.so' to '/usr/lib/a.so.dpkg-new': failed to write ({FULL})\n")
SCRIPT = "dpkg: error processing package raye-wine (--configure):\n"


@pytest.mark.parametrize("out, code", [
    (DPKG, "boot-full"), (INITRD, "boot-full"),
    # the initramfs is put together on the disk first
    (INITRD.replace("'cpio on stdout'", "'/var/tmp/mkinitramfs_a1/x'"), "no-space"),
    (DISK, "no-space"), (SCRIPT, "package-failed"),
    # the disk is what ran out, a kernel only stands next to it
    (DISK + "update-initramfs: Generating /boot/initrd.img-7.3.8-r1-raye\n", "no-space"),
    ("E: Could not get lock\n", "install-failed")])
def test_a_failed_install_says_what_was_full(out, code):
    state = ru.State()
    ru.install_error(state, out)
    assert state.phase == "error" and state.error["code"] == code


@pytest.mark.parametrize("room, code", [(False, "boot-full"), (True, None)])
def test_a_kernel_left_out_at_start_up_is_told(paths, offline, monkeypatch, room, code):  # noqa: F811
    left = [{"name": "linux-image-7.3.10-r1-raye", "from": "", "to": "2", "origin": "Raye", "kind": "kernel"}]
    monkeypatch.setattr(ru, "still_pending", lambda pending: left)
    monkeypatch.setattr(ru, "kernels_without_room", lambda plan: set() if room else {left[0]["name"]})
    state = ready_state()
    ru.arm(state, "restart")
    ru.install_offline(state, now=2.0)
    assert (state.error or {}).get("code") == code
    assert state.phase == ("error" if code else "idle")
    # the others did go in, and nothing asks for one more restart
    assert state.lastInstall["ok"] and not state.needsRestart
    assert ru.validate(ru.to_json(state)) == []


def test_the_reason_is_a_known_code():
    assert "boot-full" in ru.ERROR_CODES


@pytest.mark.parametrize("out, code", [(DISK, "no-space"), (INITRD, "boot-full")])
def test_an_install_in_use_that_ran_out_of_room_says_so(apt, monkeypatch, out, code):  # noqa: F811
    # a restart would fail the same way: it is not what is asked for
    state = downloaded(apt)
    monkeypatch.setattr(ru, "run_with_status", lambda cmd, on_status: (100, out))
    state = ru.install_live(state)
    assert state.phase == "error" and state.error["code"] == code
    assert not state.needsRestart and state.readyId == ""
    assert state.pending and state.lastInstall["ok"] is False
    assert ru.validate(ru.to_json(state)) == []
    # room was made: the next look offers it again, the restart takes it
    monkeypatch.setattr(ru, "run_with_status", apt.stream)
    state = ru.download(ru.check(state))
    assert state.phase == "ready" and state.needsRestart and state.error is None


# the same after Raye keeps the good start file (raye-base 1.1.0~dev12)
KEPT = ("update-initramfs: Generating /boot/initrd.img-7.0.0-56-generic\n"
        f"cat: -: {FULL}\n"
        "E: mkinitramfs failure 3cpio 1\n"
        "update-initramfs: failed for /boot/initrd.img-7.0.0-56-generic with 1.\n"
        "dpkg: error processing package initramfs-tools (--configure):\n")


@pytest.mark.parametrize("part", ["FW", "OL"])
def test_the_first_and_last_part_of_a_start_file_count_as_boot_too(part):
    # cat names what it reads, in /var/tmp; what is full is where it writes
    said = KEPT.replace("cat: -:", f"cat: /var/tmp/mkinitramfs-{part}_a1B2c3:")
    assert ru.what_is_full(said) == "boot-full"


@pytest.mark.parametrize("said, code", [(KEPT, "boot-full"), (DISK, "no-space"),
                                        ("dpkg: error processing package initramfs-tools (--configure):\n", "repair-failed")])
@pytest.mark.parametrize("fix_sim", ["", "Conf initramfs-tools (0.151 Ubuntu:26.04 [all])\n"])
def test_a_repair_without_room_says_so_too(paths, monkeypatch, said, code, fix_sim):
    # the repair after the restart must not hide the reason behind a package name
    half = Apt(audit="The following packages are only half configured:\n initramfs-tools\n",
               fix_sim=fix_sim, stuck=True, fix_rc=100)

    def run(cmd, **kw):
        rc, out, err = half.run(cmd, **kw)
        return (1, said, err) if "--configure" in cmd else (rc, out, err)
    monkeypatch.setattr(ru, "run", run)
    state = ru.State(phase="idle")
    assert ru.heal(state) is False
    assert state.phase == "error" and state.error["code"] == code
    assert ru.validate(ru.to_json(state)) == []
