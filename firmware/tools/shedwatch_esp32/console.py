"""Whether a question can be asked: shown to the user, and the answer read."""

import os
import sys


def can_ask(stdin=None, stdout=None, platform=sys.platform):
    """True only if both ends are a terminal.

    On Windows getpass reads the keyboard of the attached console whatever stdin is, and a program can have
    a console that nobody sees:
    - PowerShell ISE pipes a program's output into its own pane, but gives it a hidden console, so stdin can
      look interactive while prompts go unseen and reads wait forever. Its stdout isn't a console.
      Programs started from ISE in other ways (Start-Process -NoNewWindow) can have all their handles on that
      console; ISE itself is attached to it, which is how that is recognised.
    - Git Bash's own window (mintty, without winpty) is a pair of pipes, also with a hidden console behind.
    isatty() is also true for NUL, so the handles are checked to be a console's. (The console window's
    visibility is no use: it is hidden in Windows Terminal too.)"""
    stdin, stdout = stdin or sys.stdin, stdout or sys.stdout
    try:
        if not (stdin.isatty() and stdout.isatty()):
            return False
    except (AttributeError, ValueError, OSError):  # no stream, or closed
        return False
    if platform != "win32":
        return True
    if not (is_console(stdin) and is_console(stdout)):
        return False
    return not any(p.lower() == "powershell_ise.exe" for p in console_programs())


def _kernel32():
    import ctypes
    from ctypes import wintypes as w

    k = ctypes.WinDLL("kernel32", use_last_error=True)
    k.GetConsoleMode.argtypes = [w.HANDLE, ctypes.POINTER(w.DWORD)]
    k.GetConsoleProcessList.argtypes = [ctypes.POINTER(w.DWORD), w.DWORD]
    k.GetConsoleProcessList.restype = w.DWORD
    k.OpenProcess.argtypes = [w.DWORD, w.BOOL, w.DWORD]
    k.OpenProcess.restype = w.HANDLE
    k.QueryFullProcessImageNameW.argtypes = [w.HANDLE, w.DWORD, w.LPWSTR, ctypes.POINTER(w.DWORD)]
    k.CloseHandle.argtypes = [w.HANDLE]
    return k


def is_console(stream):
    """Windows: the stream's handle is a console's (not a pipe, a file or NUL)."""
    import ctypes
    import msvcrt

    try:
        handle = msvcrt.get_osfhandle(stream.fileno())
    except (AttributeError, ValueError, OSError):
        return False
    return bool(_kernel32().GetConsoleMode(handle, ctypes.byref(ctypes.c_ulong())))


def console_programs():
    """Windows: names of the programs attached to this console, as far as they can be read."""
    import ctypes

    k = _kernel32()
    size = 64
    while True:
        pids = (ctypes.c_ulong * size)()
        n = k.GetConsoleProcessList(pids, size)
        if n <= size:
            break
        size = n + 16
    names = []
    for pid in pids[:n]:
        process = k.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
        if not process:
            continue
        try:
            path = ctypes.create_unicode_buffer(32768)
            if k.QueryFullProcessImageNameW(process, 0, path, ctypes.byref(ctypes.c_ulong(len(path)))):
                names.append(os.path.basename(path.value))
        finally:
            k.CloseHandle(process)
    return names
