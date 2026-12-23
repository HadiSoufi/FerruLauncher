"""Sends key chords to the launcher window, and only to it.

Before every single key event it checks that the foreground window belongs to
ferrulauncher.exe; if not, it releases any modifiers it is holding and exits without
sending anything more.

Usage: send_keys.py ctrl+p down back back text:hello
"""
import ctypes, ctypes.wintypes as wt, subprocess, sys, time

user32 = ctypes.windll.user32
VK = {"ctrl": 0x11, "shift": 0x10, "alt": 0x12, "comma": 0xBC, "down": 0x28, "up": 0x26,
      "enter": 0x0D, "escape": 0x1B, "tab": 0x09, "p": 0x50, "back": 0x08, "a": 0x41}
KEYUP, UNICODE = 0x2, 0x4

class KI(ctypes.Structure):
    _fields_ = [("wVk", wt.WORD), ("wScan", wt.WORD), ("dwFlags", wt.DWORD), ("time", wt.DWORD), ("dwExtraInfo", ctypes.c_size_t)]
class INPUT(ctypes.Structure):
    class _U(ctypes.Union):
        _fields_ = [("ki", KI), ("pad", ctypes.c_byte * 32)]
    _anonymous_ = ("u",)
    _fields_ = [("type", wt.DWORD), ("u", _U)]

out = subprocess.run(["tasklist", "/FO", "CSV", "/NH", "/FI", "IMAGENAME eq ferrulauncher.exe"], capture_output=True, text=True).stdout
LAUNCHER_PIDS = {int(l.split('","')[1]) for l in out.splitlines() if l.startswith('"')}
held_modifiers = []

def launcher_in_front():
    pid = wt.DWORD()
    user32.GetWindowThreadProcessId(user32.GetForegroundWindow(), ctypes.byref(pid))
    return pid.value in LAUNCHER_PIDS

def raw_send(vk=0, scan=0, flags=0):
    i = INPUT(type=1); i.ki = KI(vk, scan, flags, 0, 0)
    user32.SendInput(1, ctypes.byref(i), ctypes.sizeof(INPUT))

def send(vk=0, scan=0, flags=0):
    if not launcher_in_front():
        for m in held_modifiers:
            raw_send(m, flags=KEYUP)
        sys.exit("stopped: the launcher is no longer the foreground window")
    raw_send(vk, scan, flags)

for arg in sys.argv[1:]:
    if arg.startswith("text:"):
        for ch in arg[5:]:
            send(scan=ord(ch), flags=UNICODE)
            send(scan=ord(ch), flags=UNICODE | KEYUP)
    else:
        keys = [VK[k] for k in arg.split("+")]
        *modifiers, main = keys
        for m in modifiers:
            send(m); held_modifiers.append(m)
        send(main); send(main, flags=KEYUP)
        for m in reversed(modifiers):
            raw_send(m, flags=KEYUP); held_modifiers.remove(m)
    time.sleep(0.2)
print("sent", sys.argv[1:])
