# SPDX-License-Identifier: GPL-3.0-or-later
"""A server that takes the connection and then says nothing. apt waits for it
again at each file, a minute each time (8 files: 481 s, measured on
2 January 2027 with Raye's own time limits), although the next mirror of the
list works. Raye Update asks the servers first and has apt pass the silent
ones over."""
import socket
import threading

import pytest

from conftest import ru

DL = "https://dl.rayelinux.com/apt/"
GITHUB = "https://raye-linux.github.io/packages/"
UBUNTU = "http://archive.ubuntu.com/ubuntu/"
PASS_DL = ["-o", "Acquire::https::Proxy::dl.rayelinux.com=" + ru.NOBODY, *ru.NO_PAUSE]


@pytest.fixture
def servers(tmp_path, monkeypatch):
    """Mirror lists on the disk, and which servers are silent."""
    monkeypatch.setattr(ru, "ASK_SERVERS", True)
    monkeypatch.setattr(ru, "MIRROR_LISTS", str(tmp_path / "mirrors"))
    (tmp_path / "mirrors").mkdir()
    for name in ("http_proxy", "https_proxy", "all_proxy", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"):
        monkeypatch.delenv(name, raising=False)
    made = type("Servers", (), {})()
    made.silent, made.asked, made.proxy, made.slow, made.gone = set(), [], "", set(), set()

    def write(name, *uris):
        (tmp_path / "mirrors" / name).write_text(
            "# a list\n" + "".join(f"{u}\tpriority:{i}\n" for i, u in enumerate(uris, 1)))
    made.write = write

    def ask(uris, wait):
        made.asked.append((sorted(uris), wait))
        silent = {u for u in uris if u in made.silent and not (wait > ru.ANSWER_WAIT and u in made.slow)}
        return set(uris) - silent - made.gone, silent
    monkeypatch.setattr(ru, "ask_servers", ask)
    monkeypatch.setattr(ru, "run", lambda cmd, timeout=3600: (0, made.proxy, ""))
    write("raye.list", DL, GITHUB)
    return made


def test_servers_that_answer_change_nothing(servers):
    assert ru.net_opts() == []
    assert servers.asked == [([DL, GITHUB], ru.ANSWER_WAIT)]


def test_a_silent_server_is_passed_over(servers):
    servers.silent = {DL}
    assert ru.net_opts() == PASS_DL
    assert len(servers.asked) == 1          # the other one answers: no second question


def test_the_answer_serves_the_whole_run(servers):
    ru.net_opts()
    ru.net_opts()
    assert len(servers.asked) == 1
    ru.net_opts(fresh=True)
    assert len(servers.asked) == 2


def test_an_old_answer_is_not_trusted(servers, monkeypatch):
    now = [1000.0]
    monkeypatch.setattr(ru, "clock", lambda: now[0])
    ru.net_opts()
    now[0] += ru.ANSWER_KEPT + 1
    ru.net_opts()
    assert len(servers.asked) == 2


def test_a_slow_server_alone_in_its_list_gets_more_time(servers):
    servers.silent, servers.slow = {DL, GITHUB}, {DL}
    assert ru.net_opts() == ["-o", "Acquire::https::Proxy::raye-linux.github.io=" + ru.NOBODY, *ru.NO_PAUSE]
    assert servers.asked[1] == ([DL, GITHUB], ru.ANSWER_WAIT_ALONE)


def test_every_server_silent_ends_at_once_with_the_true_reason(servers):
    text = f"E: Failed to fetch {DL}x.deb  Could not connect to 127.0.0.1:9 (127.0.0.1). - connect (111: Connection refused)\n"
    servers.silent = {DL, GITHUB}
    assert len(ru.net_opts()) == 6
    assert ru.classify_error(text) == "no-internet"
    servers.write("ubuntu-nearby.list", UBUNTU)
    ru.net_opts(fresh=True)                 # Ubuntu answers: the connection is fine
    assert ru.classify_error(text) == "server"


def test_a_slow_server_next_to_one_that_refuses_gets_more_time_too(servers):
    """The other one is no help: it is blocked, or its name is not found."""
    servers.silent, servers.slow, servers.gone = {DL}, {DL}, {GITHUB}
    assert ru.net_opts() == []
    assert servers.asked[1] == ([DL], ru.ANSWER_WAIT_ALONE)


def test_a_pc_without_a_connection_is_told_so(servers):
    servers.silent, servers.gone = {DL}, {GITHUB}
    ru.net_opts()
    assert ru.classify_error("E: Could not connect to 127.0.0.1:9 (127.0.0.1).") == "no-internet"


def test_only_the_first_two_of_a_long_list_are_asked(servers):
    servers.write("ubuntu-nearby.list", UBUNTU, "http://a.example/u/", "http://b.example/u/")
    ru.net_opts()
    assert servers.asked[0][0] == sorted([DL, GITHUB, UBUNTU, "http://a.example/u/"])


def test_the_first_two_silent_do_not_hold_the_third(servers):
    servers.write("raye.list", DL, GITHUB, "https://third.example/")
    servers.silent = {DL, GITHUB}
    assert len(ru.net_opts()) == 6


@pytest.mark.parametrize("proxy", ['Acquire::http::Proxy "http://10.0.0.1:3128";\n',
                                   'Acquire::https::Proxy "http://10.0.0.1:3128";\n',
                                   'Acquire::http::ProxyAutoDetect "/usr/bin/find-it";\n'])
def test_a_pc_behind_a_proxy_is_left_alone(servers, proxy):
    servers.proxy, servers.silent = proxy, {DL}
    assert ru.net_opts() == [] and servers.asked == []


def test_an_empty_proxy_line_is_not_a_proxy(servers):
    servers.proxy, servers.silent = 'Acquire::http::Proxy "";\n', {DL}
    assert ru.net_opts() == PASS_DL


def test_a_proxy_of_the_environment_counts(servers, monkeypatch):
    monkeypatch.setenv("https_proxy", "http://10.0.0.1:3128")
    servers.silent = {DL}
    assert ru.net_opts() == []


def test_no_list_or_a_strange_one_stops_nothing(servers, tmp_path):
    servers.write("raye.list", "file:/media/usb/", "https://x y", "https://bad;host/", "http://ok.example:8080/x")
    assert ru.net_opts() == []
    for f in (tmp_path / "mirrors").iterdir():
        f.unlink()
    assert ru.net_opts(fresh=True) == []


def test_a_fault_while_asking_stops_nothing(servers, monkeypatch):
    def boom(*a):
        raise RuntimeError("no threads left")
    monkeypatch.setattr(ru, "ask_servers", boom)
    assert ru.net_opts() == []


# --- where it is used ----------------------------------------------------------

def test_the_check_the_download_and_the_repair_pass_it_over(servers, paths, monkeypatch):
    servers.silent = {DL}
    seen = []
    monkeypatch.setattr(ru, "run", lambda cmd, timeout=3600: (seen.append(cmd), (0, "", ""))[1])
    monkeypatch.setattr(ru, "run_with_status", lambda cmd, *a, **k: (seen.append(cmd), (0, ""))[1])
    ru.update_lists()
    ru._fetch(ru.State(), 10, None)
    ru._fix_install()
    asked = [c for c in seen if "apt-get" in c]
    assert len(asked) == 3
    for cmd in asked:
        assert PASS_DL[1] in cmd


# --- real sockets ---------------------------------------------------------------

@pytest.fixture
def listen():
    """A server on this machine: how(connection) is what it does."""
    opened = []

    def make(how):
        s = socket.create_server(("127.0.0.1", 0))
        opened.append(s)

        def loop():
            while True:
                try:
                    c, _ = s.accept()
                except OSError:
                    return
                opened.append(c)
                how(c)
        threading.Thread(target=loop, daemon=True).start()
        return s.getsockname()[1]
    yield make
    for s in opened:
        s.close()


def test_silence_and_answers_are_told_apart(listen):
    mute = listen(lambda c: None)
    talks = listen(lambda c: (c.recv(4096), c.sendall(b"HTTP/1.1 404 Not Found\r\n\r\n")))
    closes = listen(lambda c: c.close())
    closed = socket.create_server(("127.0.0.1", 0))
    refused = closed.getsockname()[1]
    closed.close()
    uris = [f"http://127.0.0.1:{p}/x/" for p in (mute, talks, closes, refused)]
    tls = f"https://127.0.0.1:{mute}/x/"
    spoke, silent = ru.ask_servers([*uris, tls, "http://no-such-name.invalid/"], 1)
    assert silent == {uris[0], tls} and spoke == {uris[1]}


def test_answers_are_not_waited_for_once_all_are_in(listen):
    talks = listen(lambda c: (c.recv(4096), c.sendall(b"HTTP/1.1 200 OK\r\n\r\n")))
    start = ru.time.monotonic()
    assert ru.ask_servers([f"http://127.0.0.1:{talks}/"], 20)[1] == set()
    assert ru.time.monotonic() - start < 5


def test_one_address_that_refuses_does_not_hide_the_silent_one(listen, monkeypatch):
    """localhost has two addresses; the server is silent on one, closed on the other."""
    mute = listen(lambda c: None)
    both = [(socket.AF_INET6, socket.SOCK_STREAM, 6, "", ("::1", mute, 0, 0)),
            (socket.AF_INET, socket.SOCK_STREAM, 6, "", ("127.0.0.1", mute))]
    monkeypatch.setattr(socket, "getaddrinfo", lambda *a, **k: both)
    uri = f"http://two.example:{mute}/"
    assert ru.ask_servers([uri], 1) == (set(), {uri})


def test_ipv6_that_leads_nowhere_does_not_hide_ipv4(monkeypatch):
    """A name with four addresses of each kind, on a line whose IPv6 is broken."""
    found = [(socket.AF_INET6, 1, 6, "", (f"2001:db8::{i}", 80, 0, 0)) for i in range(4)] + \
            [(socket.AF_INET, 1, 6, "", (f"192.0.2.{i}", 80)) for i in range(4)]
    monkeypatch.setattr(socket, "getaddrinfo", lambda *a, **k: found)
    tried = []

    def speaks(address, tls, host, path, wait, said):
        tried.append(address[0])
        said.append(":" not in address[0])
    monkeypatch.setattr(ru, "_speaks", speaks)
    uri = "http://two.example/"
    assert ru.ask_servers([uri], 1) == ({uri}, set())
    assert len(tried) <= ru.ASKED_ADDRESSES


def test_a_server_that_hangs_up_without_a_word_did_not_answer(listen):
    """A filter on the way reads the question and closes the line."""
    port = listen(lambda c: (c.recv(4096), c.close()))
    assert ru.ask_servers([f"http://127.0.0.1:{port}/"], 2) == (set(), set())
