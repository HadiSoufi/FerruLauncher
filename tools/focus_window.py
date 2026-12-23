"""Moves focus from the launcher to the window with the given title, as a click on
that window would. Does nothing unless the launcher is the foreground window.
Usage: focus_window.py Calculator"""
import ctypes, ctypes.wintypes as wt, subprocess, sys

user32 = ctypes.windll.user32
out = subprocess.run(["tasklist", "/FO", "CSV", "/NH", "/FI", "IMAGENAME eq ferrulauncher.exe"], capture_output=True, text=True).stdout
launcher_pids = {int(l.split('","')[1]) for l in out.splitlines() if l.startswith('"')}
pid = wt.DWORD(); user32.GetWindowThreadProcessId(user32.GetForegroundWindow(), ctypes.byref(pid))
if pid.value not in launcher_pids:
    sys.exit("the launcher is not the foreground window; nothing done")
target = user32.FindWindowW(None, sys.argv[1])
if not target:
    sys.exit(f"no window titled {sys.argv[1]!r}")
# Windows lets the process that sent the last input switch the foreground window,
# so press and release Shift first (Shift alone does nothing in either window).
class KI(ctypes.Structure):
    _fields_ = [("wVk", wt.WORD), ("wScan", wt.WORD), ("dwFlags", wt.DWORD), ("time", wt.DWORD), ("dwExtraInfo", ctypes.c_size_t)]
class INPUT(ctypes.Structure):
    class _U(ctypes.Union):
        _fields_ = [("ki", KI), ("pad", ctypes.c_byte * 32)]
    _anonymous_ = ("u",)
    _fields_ = [("type", wt.DWORD), ("u", _U)]
for flags in (0, 2):
    i = INPUT(type=1); i.ki = KI(0x10, 0, flags, 0, 0)
    user32.SendInput(1, ctypes.byref(i), ctypes.sizeof(INPUT))
ok = user32.SetForegroundWindow(target)
print("focused", sys.argv[1] if ok else "nothing (SetForegroundWindow refused)")
