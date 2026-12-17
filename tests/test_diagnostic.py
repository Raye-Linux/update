# SPDX-License-Identifier: GPL-3.0-or-later
"""A short report a person can copy into a bug report: what Raye Update
sees, written on the PC only, never sent anywhere."""
import os
import socket

from conftest import ru


def fake_run(cmd, timeout=3600):
    c = " ".join(cmd)
    if c.startswith("dpkg-query"):
        return 0, "raye-update 1.0.11\nraye-theme 1.0.18\n", ""
    if c.startswith("dpkg --audit"):
        return 0, "", ""
    if c.startswith("apt-mark showhold"):
        return 0, "firefox\n", ""
    if c.startswith("journalctl"):
        return 0, "raye-update: an earlier update was interrupted, repairing it\n", ""
    return 0, "", ""


def test_the_report_says_what_matters(paths, monkeypatch):
    monkeypatch.setattr(ru, "run", fake_run)
    monkeypatch.setattr(ru, "dpkg_busy", lambda paths=None: False)
    monkeypatch.setattr(ru, "current_channel", lambda source=None: "dev")
    st = ru.State(phase="error", error={"code": "repair-failed", "detail": "x"},
                  pending=[{"name": "raye-shell", "from": "1.0.17", "to": "1.0.18",
                            "origin": "Raye:2.0/resolute-dev", "kind": "system", "restart": True}],
                  count=1)
    text = ru.diagnostic(st, now=1797470000)
    for want in ("Raye Update diagnostic", "raye-update 1.0.11", "Channel: dev", "Phase: error",
                 "Error: repair-failed", "raye-shell 1.0.17 -> 1.0.18 (restart)", "Held: firefox",
                 "dpkg busy: no", "repairing it"):
        assert want in text, want
    assert socket.gethostname() not in text      # nothing that names the PC or its owner
    assert len(text.splitlines()) < 120


def test_each_run_leaves_the_report_for_anyone_to_read(paths, monkeypatch, tmp_path):
    monkeypatch.setattr(ru, "DIAGNOSE", True)
    out = tmp_path / "lib" / "diagnostic.txt"
    monkeypatch.setattr(ru, "DIAGNOSTIC", str(out))
    monkeypatch.setattr(ru, "diagnostic", lambda st, now=None: "report\n")
    monkeypatch.setattr(ru, "check", lambda st, now, asked=False: st)
    monkeypatch.setattr(ru, "take_check_asked", lambda: False)
    ru.run_auto(ru.State(), "check", 1000)
    assert out.read_text() == "report\n"
    assert oct(os.stat(out).st_mode & 0o777) == "0o644"


def test_a_report_that_fails_never_stops_the_run(paths, monkeypatch):
    monkeypatch.setattr(ru, "DIAGNOSE", True)
    def boom(st, now=None):
        raise RuntimeError("x")
    monkeypatch.setattr(ru, "diagnostic", boom)
    monkeypatch.setattr(ru, "check", lambda st, now, asked=False: st)
    monkeypatch.setattr(ru, "take_check_asked", lambda: False)
    assert ru.run_auto(ru.State(), "check", 1000) == 0


def test_the_command_prints_it(paths, monkeypatch, capsys):
    monkeypatch.setattr(ru, "diagnostic", lambda st, now=None: "report\n")
    assert ru.main(["raye-update", "diagnostic"]) == 0
    assert capsys.readouterr().out == "report\n"
