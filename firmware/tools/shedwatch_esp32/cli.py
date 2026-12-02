"""shedwatch-esp32: flash and configure a Shedwatch ESP32 over USB."""

import argparse
import getpass
import ipaddress
import sys
import tempfile
import time
from dataclasses import dataclass, field
from pathlib import Path

import serial.tools.list_ports

from . import bundle as bundle_mod
from . import flasher, token
from .serial_link import Link, LinkError, LinkTimeout, safe_text

DEFAULT_BUNDLE = Path(__file__).resolve().parents[2] / "dist"
WIFI_WAIT_S = 60
WIFI_GIVE_UP_S = 10  # a wrong password or missing network that persists this long
BOOT_WAIT_S = 30
TRIAL_MESSAGE = (
    "The device is checking a new firmware version (this can take up to 10 minutes) and refuses changes "
    "until it is done. Try again later."
)
WIFI_MESSAGES = {
    "auth_failed": "Probably the wrong password (or a weak signal).",
    "not_found": "The network wasn't found. Check the name, and that it is a 2.4 GHz network in range.",
    "no_ip": "The device joined the network but got no IP address. Check that the router hands out addresses.",
}
FLASH_FAILED = (
    "Flashing failed (esptool exit code {code}). The board may now be unbootable, but the flash can simply be "
    "repeated: check the cable and run the same command again. Wi-Fi and token settings were not touched."
)
MISSING_ESPTOOL = "esptool isn't installed. Install it with: pip install \"esptool>=5,<6\""


class ToolError(Exception):
    pass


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


def say(env, text=""):
    print(text, file=env.stdout)


def ask(env, prompt):
    try:
        return env.input(prompt)
    except EOFError:
        raise ToolError("No answer was given (input ended).") from None


def secret(env, prompt):
    try:
        return env.getpass(prompt)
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
        return "The device couldn't save to its flash. Try again; if it keeps failing, flash it again."
    if code == "bad_request":
        return "The device rejected the request as invalid."
    return f"The device refused the request ({safe_text(code)})."


def call(link, request, timeout=5):
    try:
        reply = link.request(request, timeout)
    except LinkTimeout as e:
        raise ToolError(str(e)) from None
    except LinkError as e:
        raise ToolError(str(e)) from None
    if reply.get("ok") is not True:
        raise ToolError(device_error(reply))
    return reply


def get_status(link, timeout=3):
    return call(link, {"cmd": "status"}, timeout)


def flag(reply, key):
    value = reply.get(key)
    return value if isinstance(value, bool) else None


def valid_ip(value):
    try:
        ip = ipaddress.ip_address(value)
    except ValueError:
        return None
    return str(ip) if isinstance(value, str) and not ip.is_unspecified else None


def open_link(env, port):
    try:
        return env.open_link(port)
    except LinkError as e:
        raise ToolError(str(e)) from None


def require_idle(status):
    if flag(status, "trial"):
        raise ToolError(TRIAL_MESSAGE)


def print_token(env, tok):
    say(env, f"Token: {tok}")
    say(env, "Save the token now: it can't be shown again.")


def read_wifi(env):
    ssid = ask(env, "Wi-Fi name (SSID): ")
    if not ssid:
        raise ToolError("No Wi-Fi name was entered.")
    password = secret(env, "Wi-Fi password (empty for an open network; typing is hidden): ")
    problem = wifi_problem(ssid, password)
    if problem:
        raise ToolError(problem)
    return ssid, password


def send_wifi(env, link, ssid, password):
    call(link, {"cmd": "set_wifi", "ssid": ssid, "password": password}, 5)


def wait_for_ip(env, link):
    """(state, ip): ip is set when connected. Polls up to 60 s."""
    start = env.clock()
    state, since = None, start
    while True:
        try:
            reply = link.request({"cmd": "status"}, 3)
        except LinkTimeout:
            reply = None
        except LinkError as e:
            raise ToolError(str(e)) from None
        if reply and reply.get("ok") is True:
            now = reply.get("wifi")
            ip = valid_ip(reply.get("ip"))
            if now == "connected" and ip:
                return now, ip
            if now != state:
                state, since = now, env.clock()
            if now in ("auth_failed", "not_found") and env.clock() - since >= WIFI_GIVE_UP_S:
                return now, None
        if env.clock() - start >= WIFI_WAIT_S:
            return state, None
        env.sleep(2)


def report_wifi(env, state, ip):
    """True when connected."""
    if ip:
        say(env, f"IP address: {ip}")
        return True
    say(env, WIFI_MESSAGES.get(state, f"The device didn't connect within {WIFI_WAIT_S} seconds."))
    say(env, "The Wi-Fi settings are saved and the device keeps trying. To change them, run: shedwatch-esp32 configure")
    return False


# ---- commands ----

def cmd_flash(env, args):
    path = Path(args.bundle) if args.bundle else DEFAULT_BUNDLE
    try:
        bundle = bundle_mod.load(path)
    except bundle_mod.BundleError as e:
        hint = "" if args.bundle else " Give the bundle with --bundle."
        raise ToolError(f"{e}{hint}") from None
    port = choose_port(env, args.port)
    need_esptool(env)
    say(env, f"Bundle: {safe_text(bundle.project)} {safe_text(bundle.version)} (git {safe_text(bundle.git)}), "
             f"build {safe_text(bundle.build_id[:12])}")
    check_board(env, port)

    # What the device holds now, if it runs this firmware. The port is closed before esptool uses it.
    before = None
    try:
        with env.open_link(port) as link:
            before = link.request({"cmd": "status"}, 2)
    except LinkError:
        before = None
    if before is not None and before.get("ok") is not True:
        before = None

    say(env, "Writing the firmware. The Wi-Fi and token area is not touched.")
    with tempfile.TemporaryDirectory(prefix="shedwatch-flash-") as tmp:
        pairs = []
        for f in bundle.files:
            p = Path(tmp) / f.name
            p.write_bytes(f.data)
            pairs += [hex(f.offset), str(p)]
        code, _ = env.esptool.run(
            ["--port", port, "--chip", "esp32", "--before", "default-reset", "--after", "hard-reset",
             "write-flash", "--flash-mode", "dio", "--flash-freq", "40m", "--flash-size", "4MB", *pairs],
            capture=False,
        )
    if code != 0:
        raise ToolError(FLASH_FAILED.format(code=code))
    say(env, "Flashed. Waiting for the device to start...")

    link, status = wait_for_device(env, port)
    try:
        return finish_flash(env, link, status, before)
    finally:
        link.close()


def wait_for_device(env, port):
    deadline = env.clock() + BOOT_WAIT_S
    while True:
        link = None
        try:
            link = open_link(env, port)
            status = link.request({"cmd": "status"}, 2)
            if status.get("ok") is True:
                return link, status
        except (LinkError, ToolError):
            pass
        if link is not None:
            link.close()
        if env.clock() >= deadline:
            raise ToolError("The firmware was written, but the device didn't answer on the USB port. "
                            "Check it with: shedwatch-esp32 info")
        env.sleep(1)


def confirm(env, question):
    return ask(env, question + " (yes/no): ").strip().lower() in ("yes", "y")


def finish_flash(env, link, status, before):
    reflash = before is not None
    had = lambda key: reflash and flag(before, key) is True
    problems = 0
    new_token = None
    say(env, f"Device ID: {safe_text(status.get('device_id'))}   Version: {safe_text(status.get('version'))}")

    # Token: never replace one that exists; ask when a reflash can't see it.
    if flag(status, "has_token"):
        say(env, "The device's existing token was kept.")
    else:
        go = True
        if reflash:
            lost = "had one before this flash and now reports none; that can be a flash read error" \
                if had("has_token") else "reports no token (normal if it was never set up, but a flash read error looks the same)"
            go = confirm(env, f"The device {lost}. Create a new token?")
        if go:
            candidate = token.generate()
            try:
                call(link, {"cmd": "set_token", "token": candidate}, 5)
                new_token = candidate
            except ToolError as e:
                say(env, f"No token was set: {e}")
                problems += 1
        else:
            say(env, "No token was set. Run: shedwatch-esp32 rotate-token")

    try:
        if flag(status, "has_wifi"):
            say(env, "The device's saved Wi-Fi settings were kept.")
            go = True
        else:
            go = not reflash or confirm(env, "The device reports no saved Wi-Fi settings (a flash read error looks "
                                             "the same). Set them now?")
        if go and not flag(status, "has_wifi"):
            try:
                ssid, password = read_wifi(env)
                send_wifi(env, link, ssid, password)
            except ToolError as e:
                say(env, f"Wi-Fi was not set: {e}")
                say(env, "Run: shedwatch-esp32 configure")
                go = False
                problems += 1
        if go:
            say(env, f"Waiting up to {WIFI_WAIT_S} seconds for an IP address...")
            state, ip = wait_for_ip(env, link)
            connected = report_wifi(env, state, ip)
            problems += not connected
    finally:
        if new_token:
            print_token(env, new_token)
    return 1 if problems else 0


def cmd_configure(env, args):
    port = choose_port(env, args.port)
    with open_link(env, port) as link:
        require_idle(get_status(link))
        ssid, password = read_wifi(env)
        send_wifi(env, link, ssid, password)
        say(env, f"Waiting up to {WIFI_WAIT_S} seconds for an IP address...")
        state, ip = wait_for_ip(env, link)
    return 0 if report_wifi(env, state, ip) else 1


def cmd_rotate(env, args):
    port = choose_port(env, args.port)
    with open_link(env, port) as link:
        require_idle(get_status(link))
        answer = ask(env, "A new token replaces the old one. Shedwatch must be updated with the new token, or it "
                          "can no longer reach this device. Type yes to continue: ")
        if answer.strip() != "yes":
            raise ToolError("Cancelled; the token was not changed.")
        new = token.generate()
        try:
            reply = link.request({"cmd": "set_token", "token": new}, 5)
        except LinkTimeout:
            raise ToolError("The device didn't confirm. The token may or may not have been changed, so none is "
                            "shown. Run rotate-token again.") from None
        except LinkError as e:
            raise ToolError(str(e)) from None
        if reply.get("ok") is not True:
            raise ToolError(device_error(reply))
    print_token(env, new)
    say(env, "Update the device's token in Shedwatch now.")
    return 0


def cmd_info(env, args):
    port = choose_port(env, args.port)
    with open_link(env, port) as link:
        s = get_status(link)
    ip = valid_ip(s.get("ip"))
    yes_no = lambda v: "unknown" if v is None else ("yes" if v else "no")
    say(env, f"Device ID:    {safe_text(s.get('device_id'))}")
    say(env, f"Version:      {safe_text(s.get('version'))}")
    say(env, f"IP address:   {ip or 'none'}")
    say(env, f"Wi-Fi:        {safe_text(s.get('wifi'))}")
    say(env, f"Wi-Fi saved:  {yes_no(flag(s, 'has_wifi'))}")
    say(env, f"Token saved:  {yes_no(flag(s, 'has_token'))}")
    say(env, f"On trial:     {yes_no(flag(s, 'trial'))}")
    if flag(s, "trial"):
        say(env, "The device is checking a new firmware version (this can take up to 10 minutes). Opening the USB "
                 "port resets some boards, which would already have ended the trial and rolled the device back to "
                 "its previous firmware. Avoid opening the port again until the trial is over.")
    return 0


def cmd_erase(env, args):
    port = choose_port(env, args.port)
    need_esptool(env)
    check_board(env, port)
    say(env, "This erases the whole flash: the firmware, the saved Wi-Fi settings and the token.")
    say(env, "The device must be flashed again afterwards, and Shedwatch will need a new token for it.")
    if ask(env, "Type erase to continue: ") != "erase":
        raise ToolError("Cancelled; nothing was erased.")
    code, _ = env.esptool.run(["--port", port, "--chip", "esp32", "erase-flash"], capture=False)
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
        print(f"Error: {e}", file=env.stderr)
        return 1
    except KeyboardInterrupt:
        print("Cancelled.", file=env.stderr)
        return 130
    except Exception as e:  # a bug; no traceback, which could carry a secret in a message
        print(f"Unexpected error ({type(e).__name__}). Nothing else is shown, to keep secrets out of the output.",
              file=env.stderr)
        return 70
