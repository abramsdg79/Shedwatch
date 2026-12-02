"""What happens where questions can't be asked: PowerShell ISE, Git Bash's own window, pipes.

Subprocesses use a port name that can't exist; no real port is opened."""

import io
import json
import os
import subprocess
import sys
import time
from pathlib import Path

import pytest
from conftest import Device, FakeEsptool
from test_cli import TOKEN_RE, Harness, flash_args

from shedwatch_esp32 import cli, console

TOOLS = Path(__file__).resolve().parents[1]
PORT = "NO_SUCH_PORT_SW"
REFUSED = "normal PowerShell, Command Prompt or terminal window, not PowerShell ISE"
CONFIGURED = dict(ssid="Old", password="oldpassword", token="sw1_" + "ab" * 32, wifi="connected", ip="10.0.0.5")
windows_only = pytest.mark.skipif(sys.platform != "win32", reason="Windows consoles")


def untouched(h):
    return h.opened == [] and h.esptool.calls == [] and h.prompts == [] and h.getpass_calls == []


# ---- each command ----

@pytest.mark.parametrize("command", ["configure", "rotate-token", "erase"])
@pytest.mark.parametrize("ports", [["COM7"], ["COM3", "COM7"]])
def test_commands_that_always_ask_refuse_before_touching_the_port(tmp_path, command, ports):
    h = Harness(tmp_path, device=Device(**CONFIGURED), ports=ports, interactive=False)
    assert h.run(command) == 1
    assert untouched(h) and h.sent() == [] and REFUSED in h.err.getvalue()
    h = Harness(tmp_path / "2", device=Device(**CONFIGURED), ports=ports, interactive=False)
    assert h.run(command, "--port", "COM7") == 1
    assert untouched(h) and h.sent() == [] and REFUSED in h.err.getvalue()


@pytest.mark.parametrize("command", ["info", "flash"])
def test_choosing_a_port_is_a_question_too(tmp_path, command):
    h = Harness(tmp_path, device=Device(**CONFIGURED), ports=["COM3", "COM7"], reflash=True, interactive=False)
    assert h.run(command, *(["--bundle", str(h.bundle)] if command == "flash" else [])) == 1
    assert untouched(h) and REFUSED in h.err.getvalue() and "--port" in h.err.getvalue()
    assert "COM3" in h.text and "COM7" in h.text


@pytest.mark.parametrize("argv", [["info"], ["info", "--port", "COM7"]])
def test_info_needs_no_console(tmp_path, argv):
    h = Harness(tmp_path, device=Device(**CONFIGURED), interactive=False)
    assert h.run(*argv) == 0
    assert "10.0.0.5" in h.out.getvalue()


def test_a_reflash_that_keeps_everything_needs_no_console(tmp_path):
    h = Harness(tmp_path, device=Device(**CONFIGURED), reflash=True, interactive=False)
    assert h.run(*flash_args(h)) == 0
    assert len(h.esptool.writes()) == 1 and h.prompts == []


@pytest.mark.parametrize("missing", ["token", "ssid"])
def test_a_reflash_that_would_ask_is_refused_before_writing(tmp_path, missing):
    h = Harness(tmp_path, device=Device(**{**CONFIGURED, missing: None}), reflash=True, interactive=False)
    assert h.run(*flash_args(h)) == 1
    assert h.esptool.calls == [] and h.prompts == []
    assert all(b'"set_' not in w for w in h.sent())
    assert REFUSED in h.err.getvalue() and "Nothing was written" in h.err.getvalue()


def test_a_first_flash_is_refused_before_writing(tmp_path):
    h = Harness(tmp_path, interactive=False)
    assert h.run(*flash_args(h)) == 1
    assert h.esptool.calls == [] and h.prompts == [] and REFUSED in h.err.getvalue()


def test_settings_unreadable_after_the_write_are_not_asked_about(tmp_path):
    dev = Device(**CONFIGURED)
    h = Harness(tmp_path, device=dev, reflash=True, interactive=False,
                esptool=FakeEsptool(on_write=lambda: setattr(dev, "hide_config", True)))
    assert h.run(*flash_args(h)) == 1
    assert len(h.esptool.writes()) == 1 and h.prompts == [] and h.getpass_calls == []
    assert dev.token == CONFIGURED["token"] and not TOKEN_RE.search(h.text)
    err = h.err.getvalue()
    assert "The firmware was written" in err and REFUSED in err and "Nothing was written" not in err


def test_ask_and_secret_never_wait_where_they_cannot_be_seen(tmp_path):
    h = Harness(tmp_path, inputs=["x"], interactive=False)
    for f in (cli.ask, cli.secret):
        with pytest.raises(cli.ToolError, match="not PowerShell ISE"):
            f(h.env, "? ")
    assert h.prompts == [] and h.getpass_calls == []


# ---- flushing ----

class Unflushed(io.StringIO):
    """Keeps what was really shown, as a pipe's reader sees it."""

    shown = ""

    def flush(self):
        self.shown = self.getvalue()


def test_every_message_is_shown_at_once(tmp_path):
    h = Harness(tmp_path, inputs=["Home"])
    h.env.stdout, h.env.stderr = out, err = Unflushed(), Unflushed()
    seen = []
    ask, run = h.env.input, h.esptool.run
    h.env.input = lambda prompt="": seen.append(out.shown) or ask(prompt)

    def esptool(args, capture=True):
        if not capture:
            seen.append(out.shown)
        return run(args, capture)

    h.esptool.run = esptool
    assert h.run(*flash_args(h)) == 0
    assert "Writing the firmware" in seen[0] and "Device ID" in seen[1]
    assert out.shown == out.getvalue() and TOKEN_RE.search(out.shown)
    assert cli.main(["info", "--port=-x"], env=h.env) == 1
    assert "Error" in err.shown


# ---- can_ask ----

class Stream(io.StringIO):
    def __init__(self, tty):
        super().__init__()
        self.tty = tty

    def isatty(self):
        return self.tty


@pytest.mark.parametrize("stdin,stdout", [(False, False), (False, True), (True, False)])
def test_both_ends_must_be_a_terminal(stdin, stdout):
    for platform in ("linux", "win32"):
        assert console.can_ask(Stream(stdin), Stream(stdout), platform) is False


def test_missing_and_closed_streams_cannot_ask(monkeypatch):
    monkeypatch.setattr(sys, "stdin", None)
    monkeypatch.setattr(sys, "stdout", None)
    for platform in ("linux", "win32"):
        assert console.can_ask(None, Stream(True), platform) is False
        assert console.can_ask(Stream(True), None, platform) is False
        # io raises ValueError for a closed file
        real = open(os.devnull)
        real.close()
        assert console.can_ask(real, Stream(True), platform) is False


def test_a_terminal_is_enough_elsewhere():
    assert console.can_ask(Stream(True), Stream(True), "linux") is True


@pytest.mark.parametrize("in_mode,out_mode,programs,want", [
    (True, True, ["python.exe", "powershell.exe"], True),
    (True, True, [], True),  # the list couldn't be read
    (False, True, ["python.exe"], False),  # NUL claims to be a tty
    (True, False, ["python.exe"], False),
    (True, True, ["python.exe", "PowerShell_ISE.exe"], False),  # ISE's hidden console
])
def test_windows_needs_a_console_that_can_be_seen(monkeypatch, in_mode, out_mode, programs, want):
    stdin, stdout = Stream(True), Stream(True)
    monkeypatch.setattr(console, "is_console", lambda s: in_mode if s is stdin else out_mode)
    monkeypatch.setattr(console, "console_programs", lambda: programs)
    assert console.can_ask(stdin, stdout, "win32") is want


# ---- the real thing, in subprocesses ----

def tool(*argv, **kw):
    return subprocess.run([sys.executable, "-m", "shedwatch_esp32", *argv], cwd=TOOLS, timeout=30, **kw)


@pytest.mark.parametrize("command", ["configure", "rotate-token", "erase"])
@pytest.mark.parametrize("stdin", ["open pipe", "nul", "answers"])
def test_piped_commands_end_in_a_message(command, stdin):
    r, w = os.pipe()  # never written to or closed while it runs, like Git Bash's window
    try:
        kw = {"open pipe": {"stdin": r}, "nul": {"stdin": subprocess.DEVNULL}, "answers": {"input": b"yes\n" * 5}}[stdin]
        began = time.monotonic()
        p = tool(command, "--port", PORT, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **kw)
        assert time.monotonic() - began < 25
    finally:
        os.close(r)
        os.close(w)
    assert p.returncode == 1 and REFUSED in p.stderr.decode()
    assert PORT.encode() not in p.stderr


def hidden_console(tmp_path, script, *args):
    """Runs a script with its own console, whose window is hidden, and returns its JSON result."""
    f, out = tmp_path / "script.py", tmp_path / "out.json"
    f.write_text(script, encoding="utf-8")
    info = subprocess.STARTUPINFO()
    info.dwFlags = subprocess.STARTF_USESHOWWINDOW
    info.wShowWindow = 0
    # a new console's own handles, not those of the test run
    subprocess.run([sys.executable, str(f), str(out), str(TOOLS), *args], cwd=TOOLS, timeout=60, check=True,
                   startupinfo=info, creationflags=subprocess.CREATE_NEW_CONSOLE, close_fds=True)
    return json.loads(out.read_text(encoding="utf-8"))


@windows_only
def test_a_real_console_can_ask(tmp_path):
    got = hidden_console(tmp_path, """
import json, sys
sys.path.insert(0, sys.argv[2])
sys.stdin, sys.stdout = open("CONIN$"), open("CONOUT$", "w")
from shedwatch_esp32 import console
json.dump([console.can_ask(), console.console_programs()], open(sys.argv[1], "w"))
""")
    assert got[0] is True
    assert any(p.lower().startswith("python") for p in got[1])


@windows_only
@pytest.mark.parametrize("command", ["configure", "rotate-token", "erase"])
def test_a_console_for_input_but_piped_output_ends_in_a_message(tmp_path, command):
    """As PowerShell ISE runs programs: a hidden console to read from, and the output through a pipe."""
    got = hidden_console(tmp_path, """
import json, subprocess, sys
p = subprocess.run([sys.executable, "-m", "shedwatch_esp32", sys.argv[3], "--port", "NO_SUCH_PORT_SW"],
                   cwd=sys.argv[2], stdin=open("CONIN$"), stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30)
json.dump([p.returncode, p.stderr.decode()], open(sys.argv[1], "w"))
""", command)
    assert got[0] == 1 and REFUSED in got[1]


@windows_only
def test_nul_claims_to_be_a_terminal_but_is_no_console():
    with open(os.devnull) as nul:
        assert nul.isatty() and console.is_console(nul) is False


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX terminals")
def test_a_real_terminal_can_ask():
    import pty
    main, end = pty.openpty()
    try:
        code = "import sys; from shedwatch_esp32 import console; sys.exit(0 if console.can_ask() else 3)"
        assert subprocess.run([sys.executable, "-c", code], cwd=TOOLS, stdin=end, stdout=end, timeout=30).returncode == 0
        assert subprocess.run([sys.executable, "-c", code], cwd=TOOLS, stdin=end, stdout=subprocess.PIPE,
                              timeout=30).returncode == 3
    finally:
        os.close(main)
        os.close(end)
