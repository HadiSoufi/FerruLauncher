"""Drives a test copy of the launcher (`launcher --test`) and captures what it shows.

The test copy has its own data folder (made fresh each run), never takes focus,
never hides by itself, sits at a fixed screen position, and ignores the real mouse
and keyboard, so the person at the computer can keep working. Every step waits for
the launcher's reply, which comes only once it has settled and that frame is on
screen. The script closes everything it started.

Usage:
  python tools/drive.py [options] STEP [STEP ...]

Steps (one quoted argument each):
  any control command   show | hide | query TEXT | type TEXT | key CHORD |
                        click X Y | right-click X Y | press X Y | release X Y | move X Y |
                        scroll X Y DOWN | state | click-target X Y |
                        record-shortcut SHORTCUT|cancel | type-every MS TEXT | step-times
                        (see src/test_control.rs)
  capture NAME          save the window's screen area (plus a margin) as OUT/NAME.png
  inspect               print the content window's region and extended styles
  watch COMMAND         send a control command and capture the window's top area every
                        few milliseconds for 1.5 seconds, printing the brightness of the
                        title-bar band and the capsule when either changes (shows open
                        animations and a title bar drawn by Windows)
  film NAME[@SECONDS] COMMAND
                        send a control command and capture the whole window area (as tall
                        as the window can grow) as fast as possible for 0.6 seconds (or
                        SECONDS), saving
                        each capture as OUT/NAME-NN.png and printing when it was taken
                        (for animations)
  send-message NAME [WPARAM [LPARAM]]
                        send a window message to the launcher window, as Windows would
                        (names in WINDOW_MESSAGES), and wait 300 ms for it to be drawn
  layers NAME           capture with neither, each and both of the launcher's two windows
                        (content above, glass below) and print pixel statistics for
                        places inside and outside the shapes

Options:
  --at X,Y              screen pixel of the window's top-left (default: bottom-right of
                        the primary monitor)
  --background KIND     put a known background behind the window: checker (black-and-white
                        squares, to measure blur and transparency), black or white
                        (default: desktop, whatever is on screen)
  --config FILE         use this config.toml (default: built-in test config, with
                        Calculator pinned)
  --out DIR             where captures go (default: %TEMP%/launcher-test/captures)
  --exe PATH            launcher executable (default: target/debug/ferrulauncher.exe)
"""
import argparse, ctypes, ctypes.wintypes as wt, os, shutil, socket, struct, subprocess, sys, time, zlib

user32, gdi32 = ctypes.windll.user32, ctypes.windll.gdi32
user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))  # per-monitor v2: physical pixels

PROJECT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WINDOW_WIDTH = 680
MARGIN = 40
TALLEST_WINDOW = 928  # 720 for the search view, plus 208 kept above it for the answer card

DEFAULT_CONFIG = """
[appearance]
match_windows = true
backdrop = "glass"

[[pinned]]
name = "Calculator"
[pinned.target]
kind = "app"
parsing_name = "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"
"""


# ---------- screen pixels ----------

for f, res, args in [
    (gdi32.CreateCompatibleDC, wt.HANDLE, [wt.HANDLE]), (user32.GetDC, wt.HANDLE, [wt.HWND]),
    (gdi32.CreateDIBSection, wt.HANDLE, [wt.HANDLE, ctypes.c_void_p, wt.UINT, ctypes.POINTER(ctypes.c_void_p), wt.HANDLE, wt.DWORD]),
    (gdi32.SelectObject, wt.HANDLE, [wt.HANDLE, wt.HANDLE]), (gdi32.DeleteObject, wt.BOOL, [wt.HANDLE]),
    (gdi32.DeleteDC, wt.BOOL, [wt.HANDLE]), (user32.ReleaseDC, ctypes.c_int, [wt.HWND, wt.HANDLE]),
    (gdi32.BitBlt, wt.BOOL, [wt.HANDLE, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, wt.HANDLE, ctypes.c_int, ctypes.c_int, wt.DWORD]),
]:
    f.restype, f.argtypes = res, args


class Grab:
    """Screen pixels of a rectangle, as RGB."""

    def __init__(self, left, top, width, height):
        class BIH(ctypes.Structure):
            _fields_ = [("size", wt.DWORD), ("width", wt.LONG), ("height", wt.LONG), ("planes", wt.WORD), ("bits", wt.WORD),
                        ("compression", wt.DWORD), ("image_size", wt.DWORD), ("x", wt.LONG), ("y", wt.LONG), ("used", wt.DWORD), ("important", wt.DWORD)]
        screen = user32.GetDC(None)
        dc = gdi32.CreateCompatibleDC(screen)
        bits = ctypes.c_void_p()
        header = BIH(ctypes.sizeof(BIH), width, -height, 1, 32, 0, 0, 0, 0, 0, 0)
        bitmap = gdi32.CreateDIBSection(dc, ctypes.byref(header), 0, ctypes.byref(bits), None, 0)
        old = gdi32.SelectObject(dc, bitmap)
        SRCCOPY, CAPTUREBLT = 0x00CC0020, 0x40000000
        gdi32.BitBlt(dc, 0, 0, width, height, screen, left, top, SRCCOPY | CAPTUREBLT)
        self.bgra = bytes((ctypes.c_ubyte * (width * height * 4)).from_address(bits.value))
        gdi32.SelectObject(dc, old); gdi32.DeleteObject(bitmap); gdi32.DeleteDC(dc); user32.ReleaseDC(None, screen)
        self.width, self.height = width, height

    def rgb(self, x, y):
        i = (y * self.width + x) * 4
        return self.bgra[i + 2], self.bgra[i + 1], self.bgra[i]

    def box_stats(self, x, y, width=32, height=32):
        """Mean and spread (standard deviation) of brightness in a box. The test
        checkerboard's squares are 16 pixels, so a box 32 wide always covers both colours."""
        values = [sum(self.rgb(px, py)) / 3 for py in range(y, y + height) for px in range(x, x + width)
                  if 0 <= px < self.width and 0 <= py < self.height]
        mean = sum(values) / len(values)
        spread = (sum((v - mean) ** 2 for v in values) / len(values)) ** 0.5
        return mean, spread

    def save_png(self, path):
        rows = b"".join(b"\0" + bytes(c for x in range(self.width) for c in self.rgb(x, y)) for y in range(self.height))
        chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
        with open(path, "wb") as f:
            f.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", self.width, self.height, 8, 2, 0, 0, 0))
                    + chunk(b"IDAT", zlib.compress(rows, 6)) + chunk(b"IEND", b""))


# ---------- the launcher's windows ----------

WINDOW_MESSAGES = {
    "WM_SETTEXT": 0x000C, "WM_NCPAINT": 0x0085, "WM_NCACTIVATE": 0x0086,
    "WM_NCUAHDRAWCAPTION": 0x00AE, "WM_NCUAHDRAWFRAME": 0x00AF, "WM_NCMOUSEMOVE": 0x00A0,
    "WM_NCMOUSELEAVE": 0x02A2, "WM_SETCURSOR": 0x0020, "WM_MOUSEMOVE": 0x0200,
    "WM_ACTIVATE": 0x0006, "WM_SYSCOMMAND": 0x0112,
    "WAKE_UNSEEN": 0x8001,  # the launcher's own (src/window.rs)
}


def send_message(pid, rest):
    words = rest.split()
    if not words or words[0] not in WINDOW_MESSAGES:
        return f"send-message needs one of {', '.join(WINDOW_MESSAGES)}"
    numbers = [int(v, 0) for v in words[1:3]] + [0, 0]
    hwnd = windows_of(pid).get("launcher")
    result = ctypes.c_size_t()
    sent = user32.SendMessageTimeoutW(wt.HWND(hwnd), WINDOW_MESSAGES[words[0]], ctypes.c_size_t(numbers[0]),
                                      ctypes.c_ssize_t(numbers[1]), 2, 2000, ctypes.byref(result))
    time.sleep(0.3)
    return f"{words[0]} answered {ctypes.c_ssize_t(result.value).value}" if sent else f"{words[0]} timed out"


def windows_of(pid):
    """Top-level windows of a process: {"launcher": hwnd, "glass": hwnd}."""
    found = {}
    @ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def visit(hwnd, _):
        owner = wt.DWORD(); user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid:
            title = ctypes.create_unicode_buffer(64); user32.GetWindowTextW(hwnd, title, 64)
            cls = ctypes.create_unicode_buffer(64); user32.GetClassNameW(hwnd, cls, 64)
            if title.value == "FerruLauncher":
                found["launcher"] = hwnd
            elif cls.value == "FerruLauncherGlass":
                found["glass"] = hwnd
        return True
    user32.EnumWindows(visit, 0)
    return found


def parse_state(reply):
    """Fields of a reply: window (x, y, w, h) on screen and shapes [(x, y, w, h, r)] in the window."""
    state = {}
    window = reply.split("window=")[1].split()[0]
    position, size = window.rsplit(",", 1)[0], window.rsplit(",", 1)[1]
    x, y = (int(v) for v in position.split(","))
    w, h = (int(v) for v in size.split("x"))
    state["window"] = (x, y, w, h)
    shapes = reply.split("shapes_in_window_pixels=[")[1].split("]")[0].split()
    state["shapes"] = []
    for shape in shapes:
        rect, radius = shape.split("/r")
        sx, sy, size = rect.split(",")
        sw, sh = size.split("x")
        state["shapes"].append((float(sx), float(sy), float(sw), float(sh), float(radius)))
    return state


def sample_places(state):
    """Named boxes (x, y, width, height), in window pixels, inside and outside the shapes.
    Each is at least 32 pixels wide so it spans both checkerboard colours."""
    _, _, w, h = state["window"]
    places = {"window top corner, outside the shapes": (0, 0, 32, 4)}
    shapes = state["shapes"]
    if shapes:
        x, y, sw, sh, r = shapes[0]
        places["inside the first shape"] = (int(x + r), int(y + sh / 2 - 8), 32, 16)
    if len(shapes) > 1:
        first, second = shapes[0], shapes[1]
        gap_top, gap_bottom = int(first[1] + first[3]) + 2, int(second[1]) - 2
        places["gap between the shapes"] = (int(w / 2), gap_top, 64, max(1, gap_bottom - gap_top))
        x, y, sw, sh, r = second
        places["inside the second shape, left padding"] = (int(x + 2), int(y + r), 32, 32)
        places["window bottom corner, outside the shapes"] = (0, h - 4, 32, 4)
    return places


# ---------- the test copy ----------

def default_position():
    """Bottom-right of the primary monitor, as the window's top-left corner."""
    work = wt.RECT(); user32.SystemParametersInfoW(0x30, 0, ctypes.byref(work), 0)  # SPI_GETWORKAREA
    return work.right - WINDOW_WIDTH - MARGIN - 20, work.bottom - TALLEST_WINDOW - MARGIN


class TestCopy:
    """A running test copy with a fresh data folder, and the connection that drives it."""

    def __init__(self, exe, config, at):
        data_dir = os.path.join(os.environ["TEMP"], "launcher-test", "data")
        shutil.rmtree(data_dir, ignore_errors=True)
        os.makedirs(data_dir)
        with open(os.path.join(data_dir, "config.toml"), "w", encoding="utf-8") as f:
            f.write(config)
        self.process = subprocess.Popen([exe, "--test", "--at", f"{at[0]},{at[1]}", "--data-dir", data_dir])
        try:
            port_file = os.path.join(data_dir, "control-port")
            deadline = time.time() + 15
            while not (os.path.exists(port_file) and os.path.getsize(port_file)) and time.time() < deadline:
                time.sleep(0.02)
            self.connection = socket.create_connection(("127.0.0.1", int(open(port_file).read())), timeout=30)
        except BaseException:
            self.process.terminate()
            raise
        self.replies = self.connection.makefile("r", encoding="utf-8")

    def send(self, command):
        self.connection.sendall((command + "\n").encode("utf-8"))

    def reply(self):
        return self.replies.readline().strip()

    def ask(self, command):
        self.send(command)
        return self.reply()

    def close(self):
        self.connection.close()
        self.process.terminate()
        self.process.wait()


# ---------- main ----------

def main():
    if len(sys.argv) > 1 and sys.argv[1] == "--checker-window":
        return checker_window(*(int(v) for v in sys.argv[2:6]), sys.argv[6] if len(sys.argv) > 6 else "checker")
    parser = argparse.ArgumentParser(usage=__doc__.replace("%", "%%"))
    parser.add_argument("--at")
    parser.add_argument("--background", choices=["checker", "black", "white", "desktop"], default="desktop")
    parser.add_argument("--config")
    parser.add_argument("--out", default=os.path.join(os.environ["TEMP"], "launcher-test", "captures"))
    parser.add_argument("--exe", default=os.path.join(PROJECT, "target", "debug", "ferrulauncher.exe"))
    parser.add_argument("steps", nargs="+")
    options = parser.parse_args()

    at = tuple(int(v) for v in options.at.split(",")) if options.at else default_position()
    os.makedirs(options.out, exist_ok=True)
    config = open(options.config, encoding="utf-8").read() if options.config else DEFAULT_CONFIG

    background = launcher = None
    try:
        if options.background != "desktop":
            background = subprocess.Popen([sys.executable, "-I", os.path.abspath(__file__), "--checker-window",
                                           str(at[0] - MARGIN), str(at[1] - MARGIN), str(WINDOW_WIDTH + 2 * MARGIN), str(TALLEST_WINDOW + 2 * MARGIN),
                                           options.background])
            time.sleep(1.0)
        launcher = TestCopy(options.exe, config, at)
        pid = launcher.process.pid
        state = None
        for step in options.steps:
            word, _, rest = step.partition(" ")
            if word == "inspect":
                inspect(pid)
                continue
            if word == "watch":
                launcher.send(rest)
                watch(at, options.out)
                reply = launcher.reply()
                print(f"> {rest}\n  {reply}")
                if reply.startswith("ok"):
                    state = parse_state(reply)
                continue
            if word == "film":
                name, _, command = rest.partition(" ")
                name, _, seconds = name.partition("@")
                if state is None:
                    print(f"{step}: needs a control command first"); continue
                launcher.send(command)
                film(at, state, options.out, name, float(seconds or 0.6))
                reply = launcher.reply()
                print(f"> {command}\n  {reply}")
                if reply.startswith("ok") and "window=" in reply:
                    state = parse_state(reply)
                continue
            if word == "send-message":
                print(f"> {step}\n  {send_message(pid, rest)}")
                continue
            if word in ("capture", "layers"):
                if state is None:
                    print(f"{step}: needs a control command first"); continue
                if word == "capture":
                    capture(state, os.path.join(options.out, rest + ".png"))
                else:
                    layers(state, pid, options.out, rest)
                continue
            reply = launcher.ask(step)
            print(f"> {step}\n  {reply}")
            if reply.startswith("ok") and "window=" in reply:
                state = parse_state(reply)
    finally:
        if launcher:
            launcher.close()
        if background:
            background.terminate()
    print(f"captures in {options.out}")


def capture(state, path):
    x, y, w, h = state["window"]
    Grab(x - MARGIN, y - MARGIN, w + 2 * MARGIN, h + 2 * MARGIN).save_png(path)
    print(f"  saved {path}")


def layers(state, pid, out, name):
    handles = windows_of(pid)
    x, y, w, h = state["window"]
    SW_HIDE, SW_SHOWNOACTIVATE = 0, 4
    grabs = {}
    combinations = [("neither window", 0, 0), ("content window only", 1, 0), ("glass window only", 0, 1), ("both windows", 1, 1)]
    if "glass" not in handles:
        print("  (no glass window in this run)")
        combinations = combinations[:2]
    for label, show_content, show_glass in combinations:
        # The glass window follows the content window when that one is shown, so set it second.
        user32.ShowWindow(handles["launcher"], SW_SHOWNOACTIVATE if show_content else SW_HIDE)
        if "glass" in handles:
            user32.ShowWindow(handles["glass"], SW_SHOWNOACTIVATE if show_glass else SW_HIDE)
        time.sleep(0.3)
        grabs[label] = Grab(x, y, w, h)
        grabs[label].save_png(os.path.join(out, f"{name} - {label}.png"))
    user32.ShowWindow(handles["launcher"], SW_SHOWNOACTIVATE)
    places = sample_places(state)
    print(f"  brightness mean / spread (a sharp checkerboard is about 128 / 128; blurred or covered, the spread drops)")
    print("  " + " " * 22 + "".join(f"{label:>22}" for label in grabs))
    for place, box in places.items():
        cells = "".join(f"{'%5.0f / %-5.0f' % grab.box_stats(*box):>22}" for grab in grabs.values())
        print(f"  {place[:40]:<40}\n  {'':22}{cells}")
    print(f"  saved {out}\\{name} - *.png")


def film(at, state, out, name, seconds=0.6):
    """Captures the window's area, as tall as the window can grow, as fast as possible
    while a command takes effect, and saves every capture."""
    # The window's place before its first showing is not the test position.
    x, y = at
    w = max(state["window"][2], WINDOW_WIDTH + 4)
    start = time.time()
    grabs = []
    while time.time() - start < seconds:
        taken = (time.time() - start) * 1000
        grabs.append((taken, Grab(x - MARGIN, y - MARGIN, w + 2 * MARGIN, TALLEST_WINDOW + 2 * MARGIN)))
    # Saved afterwards: writing a PNG takes far longer than a frame.
    for count, (taken, grab) in enumerate(grabs):
        grab.save_png(os.path.join(out, f"{name}-{count:02}.png"))
        print(f"  {taken:5.0f} ms: {name}-{count:02}.png")


def watch(at, out, seconds=1.5):
    """Captures the window's area repeatedly while a command takes effect. Prints the
    brightness of the title-bar band (top 24px) and of the capsule's middle whenever
    either changes, and saves those captures as watch-NN.png."""
    x, y = at
    start = time.time()
    previous = None
    saved = 0
    captures = 0
    print("  ms: title band / capsule middle brightness")
    while time.time() - start < seconds:
        grab = Grab(x, y, 700, 60)
        captures += 1
        band = grab.box_stats(40, 2, 600, 20)[0]
        middle = grab.box_stats(100, 26, 400, 4)[0]
        if previous is None or abs(band - previous[0]) >= 2 or abs(middle - previous[1]) >= 2:
            name = f"watch-{saved:02}.png"
            grab.save_png(os.path.join(out, name))
            saved += 1
            print(f"  {(time.time() - start) * 1000:5.0f}: {band:5.0f} / {middle:5.0f}   {name}")
            previous = (band, middle)
    print(f"  ({captures} captures; only changes are listed)")


def inspect(pid):
    gdi32.CreateRectRgn.restype = wt.HANDLE
    user32.GetWindowRgn.argtypes = [wt.HWND, wt.HANDLE]
    gdi32.GetRgnBox.argtypes = [wt.HANDLE, ctypes.POINTER(wt.RECT)]
    gdi32.GetRegionData.argtypes = [wt.HANDLE, wt.DWORD, ctypes.c_void_p]
    user32.GetWindowLongPtrW.restype = ctypes.c_longlong
    print("  all top-level windows of the process:")
    print("\n".join(all_windows(pid)))
    for name, hwnd in windows_of(pid).items():
        region = gdi32.CreateRectRgn(0, 0, 0, 0)
        kind = user32.GetWindowRgn(hwnd, region)
        box = wt.RECT(); gdi32.GetRgnBox(region, ctypes.byref(box))
        rectangles = (gdi32.GetRegionData(region, 0, None) - 32) // 16 if kind > 1 else 0
        kinds = {0: "none set", 1: "empty", 2: "one rectangle", 3: "complex"}
        user32.GetClassLongPtrW.restype = ctypes.c_ulonglong
        style = user32.GetWindowLongPtrW(hwnd, -16) & 0xFFFFFFFF
        class_style = user32.GetClassLongPtrW(hwnd, -26)
        print(f"  {name} window: style {style:#010x}, extended style {user32.GetWindowLongPtrW(hwnd, -20) & 0xFFFFFFFF:#010x}, class style {class_style:#06x}")
        user32.GetDC.restype = wt.HANDLE
        user32.GetDC.argtypes = [wt.HWND]
        gdi32.GetPixelFormat.argtypes = [wt.HANDLE]
        dc = user32.GetDC(hwnd)
        print(f"  {name} window: pixel format {gdi32.GetPixelFormat(dc)}")
        user32.ReleaseDC(hwnd, dc)
        window_rect, client_rect, client_origin = wt.RECT(), wt.RECT(), wt.POINT(0, 0)
        user32.GetWindowRect(hwnd, ctypes.byref(window_rect))
        user32.GetClientRect(hwnd, ctypes.byref(client_rect))
        user32.ClientToScreen(hwnd, ctypes.byref(client_origin))
        print(f"  {name} window: outer {window_rect.left},{window_rect.top} {window_rect.right - window_rect.left}x{window_rect.bottom - window_rect.top}, "
              f"client area {client_origin.x},{client_origin.y} {client_rect.right}x{client_rect.bottom}")
        ex = user32.GetWindowLongPtrW(hwnd, -20)
        flags = {0x80: "tool window", 0x8: "topmost", 0x8000000: "no activate", 0x200000: "no redirection bitmap", 0x80000: "layered"}
        print(f"  {name} window: region {kinds.get(kind, kind)}, box {box.left},{box.top} to {box.right},{box.bottom}, "
              f"{rectangles} rectangles; styles: {', '.join(v for b, v in flags.items() if ex & b)}")
        gdi32.DeleteObject(region)


def all_windows(pid):
    """Every top-level window of the process, shown or not."""
    rows = []
    @ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def visit(hwnd, _):
        owner = wt.DWORD(); user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid:
            title = ctypes.create_unicode_buffer(64); user32.GetWindowTextW(hwnd, title, 64)
            cls = ctypes.create_unicode_buffer(64); user32.GetClassNameW(hwnd, cls, 64)
            r = wt.RECT(); user32.GetWindowRect(hwnd, ctypes.byref(r))
            shown = "shown" if user32.IsWindowVisible(hwnd) else "hidden"
            rows.append(f"    {shown:<6} {r.left},{r.top} {r.right - r.left}x{r.bottom - r.top}  class {cls.value!r} title {title.value!r}")
        return True
    user32.EnumWindows(visit, 0)
    return rows


def checker_window(x, y, width, height, kind="checker"):
    import tkinter as tk
    square = 16 if kind == "checker" else 0
    root = tk.Tk()
    root.overrideredirect(True)
    root.attributes("-topmost", True)
    root.geometry(f"{width}x{height}+{x}+{y}")
    canvas = tk.Canvas(root, width=width, height=height, highlightthickness=0, bg="white" if kind == "white" else "black")
    canvas.pack()
    for row in range(height // square + 1 if square else 0):
        for column in range(width // square + 1):
            if (row + column) % 2 == 0:
                canvas.create_rectangle(column * square, row * square, (column + 1) * square, (row + 1) * square, fill="white", width=0)
    root.mainloop()


if __name__ == "__main__":
    main()
