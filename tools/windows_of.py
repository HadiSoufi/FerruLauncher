"""Lists the top-level windows of processes with the given image name: handle,
visible or hidden, title, position and size."""
import ctypes, ctypes.wintypes as wt, subprocess, sys

image = sys.argv[1] if len(sys.argv) > 1 else "ferrulauncher.exe"
out = subprocess.run(["tasklist", "/FO", "CSV", "/NH", "/FI", f"IMAGENAME eq {image}"], capture_output=True, text=True).stdout
pids = {int(line.split('","')[1]) for line in out.splitlines() if line.startswith('"')}
print(f"{image} processes: {sorted(pids) or 'none'}")

user32 = ctypes.windll.user32
EnumProc = ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)

def visit(hwnd, _):
    pid = wt.DWORD()
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    if pid.value in pids:
        title = ctypes.create_unicode_buffer(256)
        user32.GetWindowTextW(hwnd, title, 256)
        r = wt.RECT()
        user32.GetWindowRect(hwnd, ctypes.byref(r))
        state = "visible" if user32.IsWindowVisible(hwnd) else "hidden"
        print(f"  window {hwnd}: {state}, title \"{title.value}\", at {r.left},{r.top}, size {r.right - r.left}x{r.bottom - r.top}")
    return True

user32.EnumWindows(EnumProc(visit), 0)
fg = user32.GetForegroundWindow()
pid = wt.DWORD(); user32.GetWindowThreadProcessId(fg, ctypes.byref(pid))
print(f"foreground window {fg} belongs to {'the launcher' if pid.value in pids else 'another process'}")
