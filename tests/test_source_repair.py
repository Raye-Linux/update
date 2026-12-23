# SPDX-License-Identifier: GPL-3.0-or-later
"""apt reads its source files before the hook that writes the mirror lists
runs, so a broken one is repaired before apt starts, not during the look."""
import raye_update as ru


def calls_of(monkeypatch, tmp_path, there=True, broken=False):
    tool = tmp_path / "raye-ubuntu-mirrors"
    if there:
        tool.write_text("")
    calls = []

    def run(cmd, timeout=3600):
        calls.append(cmd)
        return (2, "", "unknown option") if broken and cmd[0] == str(tool) else (0, "", "")
    monkeypatch.setattr(ru, "UBUNTU_MIRRORS", str(tool))
    monkeypatch.setattr(ru, "run", run)
    rc = ru.update_lists()[0]
    return str(tool), calls, rc


def test_the_sources_are_repaired_before_apt_reads_them(monkeypatch, tmp_path):
    tool, calls, rc = calls_of(monkeypatch, tmp_path)
    assert calls[0] == [tool, "--repair"]
    assert calls[1][:2] == ["apt-get", "update"] and rc == 0


def test_a_missing_or_older_tool_never_stops_the_look(monkeypatch, tmp_path):
    _, calls, rc = calls_of(monkeypatch, tmp_path, there=False)
    assert [c[0] for c in calls] == ["apt-get"] and rc == 0
    _, calls, rc = calls_of(monkeypatch, tmp_path, broken=True)
    assert calls[-1][0] == "apt-get" and rc == 0
