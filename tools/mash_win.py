"""Mashes the Windows key at the running launcher, as a person would, and reports whether
Start came to the front. The key events carry the launcher's keyboard stand-in mark, so
its hook treats them as the keyboard's. Takes focus while it runs; puts the window that
was in front back afterwards.

Usage: mash_win.py [--taps N] [--runs N] [--seed N]
Prints each run's window-in-front timeline and the launcher's log lines from it."""
import argparse, ctypes, ctypes.wintypes as wt, os, random, subprocess, sys, threading, time

user32 = ctypes.windll.user32
kernel32 = ctypes.windll.kernel32
KEYBOARD_STAND_IN = 0x4C41_554E
VK_LWIN, VK_ESCAPE, VK_SHIFT = 0x5B, 0x1B, 0x10
KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP = 1, 2
START_PROGRAMS = {"SearchHost.exe", "StartMenuExperienceHost.exe"}
LOG = os.path.join(os.environ["APPDATA"], "FerruLauncher", "events.log")


class KI(ctypes.Structure):
    _fields_ = [("wVk", wt.WORD), ("wScan", wt.WORD), ("dwFlags", wt.DWORD), ("time", wt.DWORD), ("dwExtraInfo", ctypes.c_size_t)]


class INPUT(ctypes.Structure):
    class _U(ctypes.Union):
        _fields_ = [("ki", KI), ("pad", ctypes.c_byte * 32)]
    _anonymous_ = ("u",)
    _fields_ = [("type", wt.DWORD), ("u", _U)]


def send_key(vk, up, scan=0, flags=0, extra=0):
    i = INPUT(type=1)
    i.ki = KI(vk, scan, flags | (KEYEVENTF_KEYUP if up else 0), 0, extra)
    user32.SendInput(1, ctypes.byref(i), ctypes.sizeof(INPUT))


def windows_key(up):
    send_key(VK_LWIN, up, scan=0x5B, flags=KEYEVENTF_EXTENDEDKEY, extra=KEYBOARD_STAND_IN)


def program_of(hwnd):
    if not hwnd:
        return "no window"
    pid = wt.DWORD()
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    handle = kernel32.OpenProcess(0x1000, False, pid.value)
    if not handle:
        return f"process {pid.value}"
    buf = ctypes.create_unicode_buffer(512)
    size = wt.DWORD(512)
    kernel32.QueryFullProcessImageNameW(handle, 0, buf, ctypes.byref(size))
    kernel32.CloseHandle(handle)
    return os.path.basename(buf.value)


def launcher_running():
    out = subprocess.run(["tasklist", "/FO", "CSV", "/NH", "/FI", "IMAGENAME eq ferrulauncher.exe"], capture_output=True, text=True).stdout
    return '"ferrulauncher.exe"' in out


def watch_front(timeline, stop, started):
    last = None
    while not stop.is_set():
        name = program_of(user32.GetForegroundWindow())
        if name != last:
            timeline.append((time.perf_counter() - started, name))
            last = name
        time.sleep(0.005)


def put_front_back(hwnd):
    for up in (False, True):
        send_key(VK_SHIFT, up)
    user32.SetForegroundWindow(hwnd)


def one_run(rng, taps):
    log_start = os.path.getsize(LOG) if os.path.exists(LOG) else 0
    original = user32.GetForegroundWindow()
    timeline, stop = [], threading.Event()
    started = time.perf_counter()
    watcher = threading.Thread(target=watch_front, args=(timeline, stop, started))
    watcher.start()
    presses = []
    for _ in range(taps):
        presses.append(time.perf_counter() - started)
        windows_key(False)
        time.sleep(rng.uniform(0.055, 0.13))
        windows_key(True)
        time.sleep(rng.uniform(0.08, 0.25))
    time.sleep(2.0)
    stop.set()
    watcher.join()
    start_seen = [t for t, name in timeline if name in START_PROGRAMS]
    front_now = program_of(user32.GetForegroundWindow())
    # Close whatever the mash left open: Escape closes Start, and hides the launcher.
    for _ in range(2):
        if program_of(user32.GetForegroundWindow()) in START_PROGRAMS | {"ferrulauncher.exe"}:
            send_key(VK_ESCAPE, False)
            send_key(VK_ESCAPE, True)
            time.sleep(0.3)
    put_front_back(original)
    with open(LOG, encoding="utf-8", errors="replace") as f:
        f.seek(log_start)
        log_lines = f.read().splitlines()
    return presses, timeline, start_seen, front_now, log_lines


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--taps", type=int, default=8)
    ap.add_argument("--runs", type=int, default=1)
    ap.add_argument("--seed", type=int, default=None)
    ap.add_argument("--quiet", action="store_true", help="only the summary line per run")
    ap.add_argument("--without-launcher", action="store_true", help="mash with no launcher running, for controls")
    args = ap.parse_args()
    if not args.without_launcher and not launcher_running():
        sys.exit("ferrulauncher.exe is not running; nothing sent")
    rng = random.Random(args.seed)
    opened_runs = 0
    for run in range(args.runs):
        presses, timeline, start_seen, front_now, log_lines = one_run(rng, args.taps)
        opened = bool(start_seen)
        opened_runs += opened
        still = " and was still in front at the end" if front_now in START_PROGRAMS else ""
        summary = f"Start came to the front {len(start_seen)} times{still}" if opened else "Start never came to the front"
        print(f"run {run + 1}: {args.taps} taps; {summary}")
        if not args.quiet or opened:
            print("  presses at " + ", ".join(f"{t * 1000:.0f}" for t in presses) + " ms")
            for t, name in timeline:
                print(f"  {t * 1000:6.0f} ms  {name} in front")
            for line in log_lines:
                print("  log: " + line)
        time.sleep(1.0)
    print(f"Start came to the front in {opened_runs} of {args.runs} runs")


if __name__ == "__main__":
    main()
