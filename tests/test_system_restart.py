# SPDX-License-Identifier: GPL-3.0-or-later
"""Raye's own packages are the system: they install at the restart.

2026-12-18, the owner's screenshot: "Raye updates (2): raye-windows-ui System
2.0.6 -> 2.0.7, raye-store System 2.0.6 -> 2.0.7 - Installing, 0 % done. You
can keep working, no restart needed." A system update is never an install
that needs no restart; apps are the Store's since 1.0.13."""
import pytest

from conftest import ru


@pytest.fixture(autouse=True)
def raye_is_system(monkeypatch):
    monkeypatch.setattr(ru, "RAYE_IS_SYSTEM", True)
    monkeypatch.setattr(ru, "package_sources", lambda names: {})


def pkg(name, origin):
    return {"name": name, "from": "1", "to": "2", "origin": origin}


def test_raye_packages_wait_for_the_restart():
    pending = [pkg("raye-store", "Raye:resolute"), pkg("raye-windows-ui", "Raye:resolute")]
    assert ru.offline_names(pending) == {"raye-store", "raye-windows-ui"}


def test_ubuntu_packages_that_need_no_restart_still_install_in_use():
    assert ru.offline_names([pkg("hello", "Ubuntu:resolute")]) == set()


def test_a_raye_package_alone_means_the_set_needs_a_restart():
    pending = [pkg("raye-store", "Raye:resolute")]
    assert ru.offline_names(pending)
