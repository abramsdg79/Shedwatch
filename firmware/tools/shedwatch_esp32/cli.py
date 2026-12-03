"""shedwatch-esp32: flash and configure a Shedwatch ESP32 over USB."""

import argparse
import getpass
import ipaddress
import signal
import sys
import tempfile
import time
import warnings
from dataclasses import dataclass, field
from pathlib import Path

import serial.tools.list_ports

from . import bundle as bundle_mod
from . import console, flasher, token
from .serial_link import Link, LinkError, LinkTimeout, encode_frame, safe_text

WIFI_WAIT_S = 60
# set_wifi is answered once the change is queued; the Wi-Fi task (main/wifi.c restart_driver) then stops the
# driver and reports "connecting" within about a second. A "connected" seen before that is the old connection,
# so it only counts after the state has left "connected", or after it has held (polled every second) for this long.
WIFI_SETTLE_S = 6
WIFI_POLL_S = 1
# The firmware starts answering a few seconds after a reset (bootloader, NVS, console task), and some USB adapters
# reset the board whenever the port opens. Requests sent before that are lost, so `status` (and only status,
# which changes nothing) is sent again until this deadline: three times the boot, to be safe.
PROBE_WAIT_S = 10
BOOT_WAIT_S = 30  # after esptool's own reset, which can be followed by another when the port is opened
TRIAL_MESSAGE = (
    "The device is checking a new firmware version (this can take up to 10 minutes) and refuses changes "
    "until it is done. Try again later."
)
WIFI_MESSAGES = {
    "auth_failed": "Probably the wrong password (or a weak signal).",
    "not_found": "The network wasn't found. Check the name, and that it is a 2.4 GHz network in range.",
    "no_ip": "The device joined the network but got no IP address. Check that the router hands out addresses.",
}
FLASH_INTERRUPTED = (
    "Interrupted while flashing. The board may now be unbootable, but the flash can simply be repeated: "
    "run the same command again. Wi-Fi and token settings were not touched."
)
ERASE_INTERRUPTED = (
    "Interrupted while erasing. The flash may be partly erased: run erase again, then flash."
)
FLASH_FAILED = (
    "Flashing failed (esptool exit code {code}). The board may now be unbootable, but the flash can simply be "
    "repeated: check the cable and run the same command again. Wi-Fi and token settings were not touched."
)
NO_CONSOLE = (
    "This command needs to ask something, and questions can't be asked here. Run it in a normal PowerShell, Command "
    "Prompt or terminal window, not PowerShell ISE. In Git Bash, put winpty in front of the command."
)
MISSING_ESPTOOL = "esptool isn't installed. Install it with: pip install \"esptool>=5,<6\""


class ToolError(Exception):
    pass


class UnknownOutcome(ToolError):
    """A request was sent but the device never confirmed it."""


@dataclass
class Env:
    stdout: object = field(default_factory=lambda: sys.stdout)
    stderr: object = field(default_factory=lambda: sys.stderr)
    input: object = input
    getpass: object = getpass.getpass
    clock: object = time.monotonic
    sleep: object = time.sleep
    list_ports: object = lambda: [p.device for p in serial.tools.list_ports.comports()]
    open_link: object = lambda port: Link(port)
    esptool: object = field(default_factory=flasher.Esptool)
    can_ask: object = console.can_ask


def default_bundle(module_file=__file__):
    """firmware/dist, but only when this runs from a source checkout (firmware/build.py is there);
    an installed package has no bundle of its own."""
    firmware = Path(module_file).resolve().parents[2]
    return firmware / "dist" if (firmware / "build.py").is_file() else None


def say(env, text=""):
    print(text, file=env.stdout, flush=True)


def complain(env, text):
    print(text, file=env.stderr, flush=True)


def need_console(env, before="", after=""):
    """Before anything is done to the board by a command that asks a question."""
    if not env.can_ask():
        raise ToolError(" ".join(t for t in (before, NO_CONSOLE, after) if t))


def ask(env, prompt):
    need_console(env)
    try:
        return env.input(prompt)
    except EOFError:
        raise ToolError("No answer was given (input ended).") from None


def secret(env, prompt):
    need_console(env)
    # getpass falls back to an echoing prompt, with only a warning, when it can't hide the typing
    with warnings.catch_warnings():
        warnings.simplefilter("error", getpass.GetPassWarning)
        try:
            return env.getpass(prompt)
        except getpass.GetPassWarning:
            raise ToolError("The password can't be hidden here, so it won't be asked for. "
                            "Run this in a normal terminal window.") from None
        except EOFError:
            raise ToolError("No answer was given (input ended).") from None


# ---- helpers ----

def choose_port(env, given):
    if given:
        if given.startswith("-"):
            raise ToolError(f"{safe_text(given)!r} isn't a port name.")
        return given
    ports = env.list_ports()
    if not ports:
        raise ToolError("No serial port was found. Plug the board in, or give one with --port.")
    if len(ports) == 1:
        return ports[0]
    say(env, "Several serial ports were found:")
    for i, p in enumerate(ports, 1):
        say(env, f"  {i}. {safe_text(p)}")
    need_console(env, after="Or give the port with --port.")
    answer = ask(env, "Which one is the board? Number: ").strip()
    if not answer.isdigit() or not 1 <= int(answer) <= len(ports):
        raise ToolError("That isn't one of the listed ports.")
    return ports[int(answer) - 1]


def need_esptool(env):
    if not env.esptool.available():
        raise ToolError(MISSING_ESPTOOL)


def check_board(env, port):
    """Chip and flash size, with esptool's own detection."""
    code, text = env.esptool.run(["--port", port, "flash-id"])
    chip = flasher.parse_chip(text)
    if code != 0 and chip is None:
        last = [safe_text(line, 160) for line in text.strip().splitlines()[-3:]]
        raise ToolError("Can't talk to the board: " + (" / ".join(last) or f"esptool exit code {code}")
                        + "\nCheck the cable and port, or hold the BOOT button while retrying.")
    if not flasher.is_classic_esp32(chip):
        if chip:
            raise ToolError(f"This board is an {safe_text(chip)}; only the classic ESP32 is supported.")
        raise ToolError("The chip type couldn't be read from esptool's output.")
    size = flasher.parse_flash_bytes(text)
    if size is None or size < flasher.MIN_FLASH:
        found = f"{size // 1024 // 1024} MB" if size else "unknown"
        raise ToolError(f"The board needs at least 4 MB of flash (found: {found}).")
    return chip, size


def wifi_problem(ssid, password):
    """Why the device would refuse these (limits are in bytes, as in sw_wifi_valid), or None."""
    try:
        s, p = ssid.encode("utf-8"), password.encode("utf-8")
    except UnicodeEncodeError:
        return "The Wi-Fi name or password isn't valid Unicode text."
    if b"\0" in s or b"\0" in p:
        return "The Wi-Fi name and password can't contain NUL characters."
    if not 1 <= len(s) <= 32:
        return f"The Wi-Fi name must be 1 to 32 bytes long (this one is {len(s)}; non-ASCII characters take 2 to 4 bytes)."
    if p and not 8 <= len(p) <= 63:
        return f"The Wi-Fi password must be 8 to 63 bytes long, or empty for an open network (this one is {len(p)})."
    return None


def device_error(reply):
    code = reply.get("error")
    if code == "on_trial":
        return TRIAL_MESSAGE
    if code == "storage":
        return ("The device couldn't save to its flash. Try again. Flashing again can't fix this, because it never "
                "touches the saved settings; if it keeps failing, run erase and then flash (erase removes the "
                "Wi-Fi settings and token).")
    if code == "bad_request":
        return "The device rejected the request as invalid."
    return f"The device refused the request ({safe_text(code)})."


def send(link, request, timeout=5, recover="Run the command again."):
    """For requests that change the device. A refusal (the device answered, or nothing was sent) is a
    ToolError. If the request may have been sent but nothing confirmed it, UnknownOutcome: it can't be
    assumed that nothing happened."""
    try:
        encode_frame(request)  # too long or not encodable: nothing is sent
    except LinkError as e:
        raise ToolError(str(e)) from None
    try:
        reply = link.request(request, timeout)
    except LinkError as e:
        raise UnknownOutcome(f"{e} The device didn't confirm, so the change may or may not have been made. "
                             f"{recover}") from None
    if reply.get("ok") is not True:
        raise ToolError(device_error(reply))
    return reply


WIFI_RECOVER = ("Run configure again to be sure (info shows only whether Wi-Fi settings are saved, not which "
                "ones).")


def send_wifi(env, link, ssid, password):
    try:
        send(link, {"cmd": "set_wifi", "ssid": ssid, "password": password}, 5, WIFI_RECOVER)
    except KeyboardInterrupt:
        complain(env, "Cancelled while the Wi-Fi settings were being sent: they may or may not have been saved. "
                 + WIFI_RECOVER)
        raise


def get_status(link, wait_s=PROBE_WAIT_S, env=None):
    """status is harmless, so it is sent again until the device answers or the deadline passes."""
    clock = env.clock if env else time.monotonic
    deadline = clock() + wait_s
    while True:
        try:
            reply = link.request({"cmd": "status"}, 2)
        except LinkTimeout:
            reply = None
        except LinkError as e:
            raise ToolError(str(e)) from None
        if reply is not None:
            if reply.get("ok") is not True:
                raise ToolError(device_error(reply))
            return reply
        if clock() >= deadline:
            raise ToolError(f"The device sent no reply in {wait_s} seconds. Is the right port selected, and is the "
                            "device flashed?")


def flag(reply, key):
    value = reply.get(key)
    return value if isinstance(value, bool) else None


def valid_ip(value):
    """A plain IPv4 address, as text; anything else (IPv6 scope IDs, escapes, odd types) is None."""
    if not isinstance(value, str):
        return None
    try:
        ip = ipaddress.IPv4Address(value)
    except ValueError:
        return None
    return None if ip.is_unspecified else str(ip)


def open_link(env, port):
    try:
        return env.open_link(port)
    except LinkError as e:
        raise ToolError(str(e)) from None


def require_idle(status):
    if flag(status, "trial"):
        raise ToolError(TRIAL_MESSAGE)


def emit(env, *lines):
    """Prints lines that must not be lost, such as a token. A Ctrl+C that lands during the print is held back
    (SIGINT ignored where that's possible) and retried if it still gets through; it is raised afterwards."""
    interrupted = False
    try:
        previous = signal.signal(signal.SIGINT, signal.SIG_IGN)
    except (ValueError, OSError):  # not the main thread
        previous = None
    try:
        for _ in range(3):
            try:
                for line in lines:
                    say(env, line)
                break
            except KeyboardInterrupt:
                interrupted = True
    finally:
        if previous is not None:
            signal.signal(signal.SIGINT, previous)
    if interrupted:
        raise KeyboardInterrupt


def token_lines(tok):
    return [f"Token: {tok}", "Save the token now: it can't be shown again."]


def unconfirmed_token_lines(tok):
    return [f"Token: {tok}",
            "The device did not confirm this token, so it may or may not be active. Try it in Shedwatch. If it is "
            "rejected, or you can't tell, run `shedwatch-esp32 rotate-token` again over USB: that replaces "
            "whatever the device holds (info can't tell which token is stored). This token can't be shown again."]


TOKEN_RECOVER = "Run rotate-token again; info can't show which token the device holds."


def send_token(env, link, tok):
    """Sets the token and shows it the moment the outcome is known, before anything else can fail or be
    interrupted. Only a definite refusal (the device answered no, or nothing was sent) shows no token: any
    other failure after the request may have gone out (no reply, a read error of any kind, Ctrl+C) leaves it
    unknown, and the token is shown as unconfirmed because it may be the one the device now has."""
    shown = False
    try:
        send(link, {"cmd": "set_token", "token": tok}, 5, TOKEN_RECOVER)
        shown = True
        emit(env, *token_lines(tok))
    except ToolError as e:
        if not isinstance(e, UnknownOutcome):
            raise  # a refusal
        emit(env, *unconfirmed_token_lines(tok))
        raise
    except BaseException:
        if not shown:
            emit(env, *unconfirmed_token_lines(tok))
        raise


def read_wifi(env):
    ssid = ask(env, "Wi-Fi name (SSID): ")
    if not ssid:
        raise ToolError("No Wi-Fi name was entered.")
    password = secret(env, "Wi-Fi password (empty for an open network; typing is hidden): ")
    problem = wifi_problem(ssid, password)
    if problem:
        raise ToolError(problem)
    return ssid, password


def wait_for_ip(env, link):
    """(state, ip), ip only when connected. Polls for up to 60 s and shows the state as it changes.
    A "connected" from before the change is not shown and doesn't count (see WIFI_SETTLE_S)."""
    start = env.clock()
    state, shown, left = None, None, False
    try:
        while True:
            try:
                reply = link.request({"cmd": "status"}, 3)
            except LinkTimeout:
                reply = None
            except LinkError as e:
                raise ToolError(str(e)) from None
            elapsed = env.clock() - start
            if reply and reply.get("ok") is True:
                state = reply.get("wifi")
                ip = valid_ip(reply.get("ip"))
                # Until another state was shown, "connected" may be the old connection.
                old = state == "connected" and shown is None and elapsed < WIFI_SETTLE_S
                if state != shown and not old:
                    say(env, f"Wi-Fi: {safe_text(state)}")
                    shown = state
                if state == "connected" and ip:
                    if left or elapsed >= WIFI_SETTLE_S:
                        return state, ip
                else:
                    left = True
            if elapsed >= WIFI_WAIT_S:
                return state, None
            env.sleep(WIFI_POLL_S)
    except KeyboardInterrupt:
        say(env, "Stopped waiting. The Wi-Fi settings are saved and the device keeps trying.")
        raise


def report_wifi(env, state, ip):
    """True when connected."""
    if ip:
        say(env, f"IP address: {ip}")
        return True
    say(env, WIFI_MESSAGES.get(state, f"The device didn't connect within {WIFI_WAIT_S} seconds."))
    say(env, "The Wi-Fi settings are saved and the device keeps trying. To change them, run: shedwatch-esp32 configure")
    return False


# ---- commands ----

def probe_before(env, port):
    """What the device holds before a flash, if it runs this firmware: its status, or None when it never
    answered (a blank board, other firmware, or a failure). Done first, before esptool resets the board.
    The port is closed again before esptool needs it."""
    try:
        with env.open_link(port) as link:
            return get_status(link, PROBE_WAIT_S, env)
    except (LinkError, ToolError):
        return None


def flash_asks(status):
    """Whether a flash asks anything of a device with this status (None: it didn't answer)."""
    return status is None or not (flag(status, "has_token") and flag(status, "has_wifi"))


def cmd_flash(env, args):
    path = Path(args.bundle) if args.bundle else default_bundle()
    if path is None:
        raise ToolError("Give the firmware bundle (a folder or ZIP made by firmware/build.py) with --bundle.")
    try:
        bundle = bundle_mod.load(path)
    except bundle_mod.BundleError as e:
        raise ToolError(str(e)) from None
    port = choose_port(env, args.port)
    need_esptool(env)
    say(env, f"Bundle: {safe_text(bundle.project)} {safe_text(bundle.version)} (git {safe_text(bundle.git)}), "
             f"build {safe_text(bundle.build_id[:12])}")

    before = probe_before(env, port)
    if flash_asks(before):
        need_console(env, after="Nothing was written to the board.")
    check_board(env, port)

    say(env, "Writing the firmware. The Wi-Fi and token area is not touched.")
    with tempfile.TemporaryDirectory(prefix="shedwatch-flash-") as tmp:
        pairs = []
        for f in bundle.files:
            p = Path(tmp).resolve() / f.name
            p.write_bytes(f.data)
            pairs += [hex(f.offset), str(p)]
        try:
            code, _ = env.esptool.run(
                ["--port", port, "--chip", "esp32", "--before", "default-reset", "--after", "hard-reset",
                 "write-flash", "--flash-mode", "dio", "--flash-freq", "40m", "--flash-size", "4MB", *pairs],
                capture=False,
            )
        except KeyboardInterrupt:
            complain(env, FLASH_INTERRUPTED)
            raise
    if code != 0:
        raise ToolError(FLASH_FAILED.format(code=code))
    say(env, "Flashed. Waiting for the device to start...")

    link, status = wait_for_device(env, port)
    try:
        if flash_asks(status):
            need_console(env, "The firmware was written, but the device reports no saved token or no saved Wi-Fi "
                              "settings (that can be a flash read error: run info to see).")
        return finish_flash(env, link, status, before)
    finally:
        link.close()


def wait_for_device(env, port):
    """Opens the port once (retrying only the open) and resends status until the firmware answers."""
    deadline = env.clock() + BOOT_WAIT_S
    while True:
        try:
            link = open_link(env, port)
            break
        except ToolError:
            if env.clock() >= deadline:
                raise
            env.sleep(1)
    try:
        return link, get_status(link, max(1, deadline - env.clock()), env)
    except ToolError:
        link.close()
        raise ToolError("The firmware was written, but the device didn't answer on the USB port. "
                        "Check it with: shedwatch-esp32 info") from None


def confirm(env, question):
    return ask(env, question + " (yes/no): ").strip().lower() in ("yes", "y")


def finish_flash(env, link, status, before):
    reflash = before is not None
    had = lambda key: reflash and flag(before, key) is True
    problems = 0
    say(env, f"Device ID: {safe_text(status.get('device_id'))}   Version: {safe_text(status.get('version'))}")

    # Token: never replace one that exists; ask whenever it isn't certain that there is none to lose.
    if flag(status, "has_token"):
        say(env, "The device's existing token was kept.")
    else:
        if not reflash:
            question = ("This tool couldn't read what the board held before the flash. If this is a new board, "
                        "answer yes to create its token. If it may already have a token that Shedwatch uses, "
                        "answer no (you can run rotate-token later). Create a new token?")
        elif had("has_token"):
            question = ("The device had a token before this flash and now reports none; that can be a flash read "
                        "error. Create a new token?")
        else:
            question = ("The device reports no token (normal if it was never set up, but a flash read error looks "
                        "the same). Create a new token?")
        if confirm(env, question):
            candidate = token.generate()
            try:
                send_token(env, link, candidate)  # shows the token as soon as the device has accepted it
            except UnknownOutcome:
                raise
            except ToolError as e:
                say(env, f"No token was set: {e}")
                problems += 1
        else:
            say(env, "No token was set. Run: shedwatch-esp32 rotate-token")

    if flag(status, "has_wifi"):
        say(env, "The device's saved Wi-Fi settings were kept.")
        go = True
    else:
        go = not reflash or confirm(env, "The device reports no saved Wi-Fi settings (a flash read error looks "
                                         "the same). Set them now?")
        if go:
            try:
                ssid, password = read_wifi(env)
                send_wifi(env, link, ssid, password)
            except UnknownOutcome:
                say(env, "The Wi-Fi settings may or may not have been set: the device didn't confirm. "
                         "Run configure to set them again (info shows only whether Wi-Fi settings are "
                         "saved, not which ones).")
                go = False
                problems += 1
            except ToolError as e:
                say(env, f"Wi-Fi was not set: {e}")
                say(env, "Run: shedwatch-esp32 configure")
                go = False
                problems += 1
    if go:
        say(env, f"Waiting up to {WIFI_WAIT_S} seconds for an IP address...")
        state, ip = wait_for_ip(env, link)
        problems += not report_wifi(env, state, ip)
    return 1 if problems else 0


def cmd_configure(env, args):
    need_console(env)
    port = choose_port(env, args.port)
    with open_link(env, port) as link:
        require_idle(get_status(link, PROBE_WAIT_S, env))
        ssid, password = read_wifi(env)
        send_wifi(env, link, ssid, password)
        say(env, f"Waiting up to {WIFI_WAIT_S} seconds for an IP address...")
        state, ip = wait_for_ip(env, link)
    return 0 if report_wifi(env, state, ip) else 1


def cmd_rotate(env, args):
    need_console(env)
    port = choose_port(env, args.port)
    with open_link(env, port) as link:
        require_idle(get_status(link, PROBE_WAIT_S, env))
        answer = ask(env, "A new token replaces the old one. Shedwatch must be updated with the new token, or it "
                          "can no longer reach this device. Type yes to continue: ")
        if answer.strip() != "yes":
            raise ToolError("Cancelled; the token was not changed.")
        new = token.generate()
        send_token(env, link, new)  # shows the token as soon as the device has accepted it
        say(env, "Update the device's token in Shedwatch now.")
    return 0


def cmd_info(env, args):
    port = choose_port(env, args.port)
    with open_link(env, port) as link:
        s = get_status(link, PROBE_WAIT_S, env)
    ip = valid_ip(s.get("ip"))
    yes_no = lambda v: "unknown" if v is None else ("yes" if v else "no")
    say(env, f"Device ID:    {safe_text(s.get('device_id'))}")
    say(env, f"Version:      {safe_text(s.get('version'))}")
    say(env, f"IP address:   {ip or 'none'}")
    say(env, f"Wi-Fi:        {safe_text(s.get('wifi'))}")
    say(env, f"Wi-Fi saved:  {yes_no(flag(s, 'has_wifi'))}")
    say(env, f"Token saved:  {yes_no(flag(s, 'has_token'))}")
    say(env, f"On trial:     {yes_no(flag(s, 'trial'))}")
    say(env, "Note: opening the USB port can reset some boards. If this one reset, a firmware trial that was "
             "running has ended and the device has rolled back to its previous firmware.")
    if flag(s, "trial"):
        say(env, "The device is checking a new firmware version (this can take up to 10 minutes). Avoid opening "
                 "the port again until the trial is over.")
    return 0


def cmd_erase(env, args):
    need_console(env)
    port = choose_port(env, args.port)
    need_esptool(env)
    check_board(env, port)
    say(env, "This erases the whole flash: the firmware, the saved Wi-Fi settings and the token.")
    say(env, "The device must be flashed again afterwards, and Shedwatch will need a new token for it.")
    if ask(env, "Type erase to continue: ") != "erase":
        raise ToolError("Cancelled; nothing was erased.")
    try:
        code, _ = env.esptool.run(["--port", port, "--chip", "esp32", "erase-flash"], capture=False)
    except KeyboardInterrupt:
        complain(env, ERASE_INTERRUPTED)
        raise
    if code != 0:
        raise ToolError(f"Erasing failed (esptool exit code {code}). It can be repeated.")
    say(env, "The flash is erased. Run: shedwatch-esp32 flash")
    return 0


COMMANDS = {"flash": cmd_flash, "configure": cmd_configure, "rotate-token": cmd_rotate, "info": cmd_info,
            "erase": cmd_erase}


def parser():
    p = argparse.ArgumentParser(prog="shedwatch-esp32", description="Flash and configure a Shedwatch ESP32 over USB.")
    sub = p.add_subparsers(dest="command", required=True)
    helps = {
        "flash": "write the firmware, keeping saved settings, then set up Wi-Fi and a token",
        "configure": "set the Wi-Fi of a flashed device",
        "rotate-token": "replace the device token (Shedwatch must be updated)",
        "info": "show the device's status",
        "erase": "erase the whole flash, including Wi-Fi and token",
    }
    for name, text in helps.items():
        s = sub.add_parser(name, help=text, description=text)
        s.add_argument("--port", help="serial port, such as COM5 or /dev/ttyUSB0 (asked for if there are several)")
        if name == "flash":
            s.add_argument("--bundle", help="bundle folder or ZIP made by firmware/build.py (default: firmware/dist)")
    return p


def main(argv=None, env=None):
    args = parser().parse_args(argv)
    if env is None:
        env = Env()
        for stream in (sys.stdout, sys.stderr):
            if hasattr(stream, "reconfigure"):
                stream.reconfigure(errors="backslashreplace")
    try:
        return COMMANDS[args.command](env, args)
    except ToolError as e:
        complain(env, f"Error: {e}")
        return 1
    except KeyboardInterrupt:
        complain(env, "Cancelled.")
        return 130
    except Exception as e:  # a bug; no traceback, which could carry a secret in a message
        complain(env, f"Unexpected error ({type(e).__name__}). Nothing else is shown, to keep secrets out of the "
                      "output.")
        return 70
