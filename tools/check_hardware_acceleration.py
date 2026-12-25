"""Checks the Hardware acceleration setting in a test copy: draws the same views with it on and
off, switched and hidden in between, and compares the pictures.

It fails when a picture is black, differs from the first one of its view, or when the space
beside the shapes takes clicks. It ends early if the launcher reports a problem with the card.

Usage:
  python tools/check_hardware_acceleration.py [EXE]
"""
import ctypes, ctypes.wintypes as wt, os, re, sys, time

import drive

CONFIG = drive.DEFAULT_CONFIG + "\n[behaviour]\nhardware_acceleration = true\n"
STEPS = ["", "switch", "hide", "switch", "hide", "switch", "switch", "switch", "hide", "switch"]
# In the test window's pixels.
SWITCH = (633, 493)
AWAY_FROM_CONTROLS = (5, 5)
ABOVE_THE_SEARCH_BOX = (340, 100)
ON_THE_SEARCH_BOX = (300, 236)
TOP_OF_SHAPES = 212
# How far a colour value may be from the same pixel's in another picture: the glass changes a little.
SAME_COLOUR = 24

user32 = ctypes.windll.user32
user32.WindowFromPoint.argtypes = [wt.POINT]
user32.WindowFromPoint.restype = wt.HWND


def window_rect(state):
    return tuple(map(int, re.search(r"window=(-?\d+),(-?\d+),(\d+)x(\d+)", state).groups()))


def picture(copy):
    left, top, width, height = window_rect(copy.ask("state"))
    time.sleep(0.25)
    grab = drive.Grab(left, top, width, height)
    return [grab.rgb(x, y) for y in range(TOP_OF_SHAPES, height, 4) for x in range(0, width, 4)]


def share_different(one, other):
    if len(one) != len(other):
        return 1.0
    return sum(max(abs(a - b) for a, b in zip(p, q)) > SAME_COLOUR for p, q in zip(one, other)) / len(one)


def takes_clicks(copy, at):
    left, top, _, _ = window_rect(copy.ask("state"))
    process = wt.DWORD()
    user32.GetWindowThreadProcessId(user32.WindowFromPoint(wt.POINT(left + at[0], top + at[1])), ctypes.byref(process))
    return process.value == copy.process.pid


def main():
    exe = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else os.path.join(drive.PROJECT, "target", "debug", "ferrulauncher.exe")
    data = os.path.join(os.environ["TEMP"], "launcher-test", "data")
    copy, first, problems = drive.TestCopy(exe, CONFIG, drive.default_position()), {}, []
    try:
        copy.ask("show")
        for step in STEPS:
            if step == "hide":
                copy.ask("hide")
                copy.ask("show")
            copy.ask("key ctrl+comma")
            if step == "switch":
                copy.ask("click %d %d" % SWITCH)
            copy.ask("move %d %d" % AWAY_FROM_CONTROLS)
            on = "hardware_acceleration = true" in open(os.path.join(data, "config.toml"), encoding="utf-8").read()
            pictures = {"settings, switch " + ("on" if on else "off"): picture(copy)}
            copy.ask("key escape")
            copy.ask("query calc")
            pictures["results"] = picture(copy)
            found = []
            for view, pixels in pictures.items():
                black = sum(p == (0, 0, 0) for p in pixels) / len(pixels)
                different = share_different(first.setdefault(view, pixels), pixels)
                if black > 0.3:
                    found.append(f"{view}: {black:.0%} black")
                if different > 0.02:
                    found.append(f"{view}: {different:.0%} different from the first picture")
            if takes_clicks(copy, ABOVE_THE_SEARCH_BOX):
                found.append("takes clicks above the search box")
            if not takes_clicks(copy, ON_THE_SEARCH_BOX):
                found.append("clicks on the search box go to another window")
            copy.ask("query ")
            print(f"{step or 'start':7} drawn by the {'graphics card' if on else 'processor'}: {', '.join(found) or 'fine'}", flush=True)
            problems += found
        with open(os.path.join(data, "events.log"), encoding="utf-8") as log:
            reports = [line.strip() for line in log if "hardware acceleration" in line or "refused the window's picture" in line]
        problems += reports
        print("\n".join(reports))
    finally:
        copy.close()
    sys.exit(1 if problems else 0)


if __name__ == "__main__":
    main()
