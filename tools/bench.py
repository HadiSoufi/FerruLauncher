"""Times a test copy of the launcher: starting, opening, typing, scrolling, idling and memory.

It drives the same test copy as drive.py, so it takes neither the focus nor the mouse. The
times come from the launcher itself (src/step_times.rs), not from when it answers, since an
answer waits for animations to end. Give several executables to compare them: each round runs
them in turn, so whatever else the computer is doing falls on all of them.

Usage:
  python tools/bench.py [--rounds N] [--config FILE] [EXE ...]

EXE is target/release/ferrulauncher.exe unless given, and needs Everything3_x64.dll beside it.
Each table cell is the median, and in brackets the time nine in ten were under.
"""
import argparse, ctypes, ctypes.wintypes as wt, os, statistics, time

import drive

TYPED_WORDS = ["note", "setup", "in"]
# Typed at KEY_INTERVAL_MS a letter, as a person would. Each word is typed in one round only
# (and by every executable): Everything answers a repeated search from memory.
QUICKLY_TYPED_WORDS = ["license", "picture", "manual", "driver", "service", "colour", "window", "travel", "budget"]
QUICK_WORDS_PER_ROUND = 3
KEY_INTERVAL_MS = 130
# The launcher has finished its last frame, as between two keys someone types.
BETWEEN_KEYS = 0.05
OPENINGS_PER_ROUND = 10
SCROLLS_PER_ROUND = 8
IDLE_SECONDS = 2.0

kernel32 = ctypes.windll.kernel32
kernel32.OpenProcess.restype = wt.HANDLE


class MemoryCounters(ctypes.Structure):
    _fields_ = [("size", wt.DWORD), ("page_faults", wt.DWORD)] + [
        (name, ctypes.c_size_t) for name in ("peak_working_set", "working_set", "peak_paged_pool", "paged_pool", "peak_other_pool",
                                             "other_pool", "pagefile", "peak_pagefile", "private")]


class ProcessUse:
    """CPU time and memory of a process this script started."""

    def __init__(self, popen):
        self.handle = wt.HANDLE(int(popen._handle))

    def cpu_ms(self):
        created, exited, kernel, user = (ctypes.c_ulonglong() for _ in range(4))
        kernel32.GetProcessTimes(self.handle, *(ctypes.byref(t) for t in (created, exited, kernel, user)))
        return (kernel.value + user.value) / 10_000

    def memory_mb(self):
        counters = MemoryCounters(size=ctypes.sizeof(MemoryCounters))
        kernel32.K32GetProcessMemoryInfo(self.handle, ctypes.byref(counters), counters.size)
        return counters.working_set / 2**20, counters.private / 2**20


def step_times(copy):
    """[(step, milliseconds)] since the last command."""
    text = copy.ask("step-times").removeprefix("ok ")
    return [(step, float(ms)) for step, _, ms in (part.rpartition("=") for part in text.split(";") if part)]


def first(steps, name, after=0.0):
    return next((ms for step, ms in steps if step == name and ms >= after), None)


def last(steps, name):
    return next((ms for step, ms in reversed(steps) if step == name), None)


def frame_times(steps):
    """How long the launcher worked on each frame it drew."""
    times, began = [], None
    for step, ms in steps:
        if step == "frame began":
            began = ms
        elif step == "frame drawn" and began is not None:
            times.append(ms - began)
            began = None
    return times


def frame_work_before(steps, name):
    """From the start of the frame in which `name` ended to its end."""
    end = last(steps, name)
    began = [ms for step, ms in steps if step == "frame began" and end is not None and ms <= end]
    return end - began[-1] if began else None


class Results:
    """Named measurements of one executable, over every round."""

    def __init__(self):
        self.values = {}

    def add(self, name, *values):
        self.values.setdefault(name, []).extend(v for v in values if v is not None)

    def cell(self, name):
        values = sorted(self.values.get(name, []))
        if not values:
            return "-"
        return f"{statistics.median(values):.1f} ({values[min(len(values) - 1, int(len(values) * 0.9))]:.1f})"


def add_search_times(results, key, steps):
    """From a key to its results being drawn."""
    results.add(f"{key}: app results drawn, ms", first(steps, "frame drawn", after=first(steps, "apps ranked")))
    for name, ranked in [("first", first(steps, "files ranked")), ("last", last(steps, "files ranked"))]:
        if ranked is not None:
            results.add(f"{key}: {name} file results drawn, ms", first(steps, "frame drawn", after=ranked))
    results.add(f"{key}: its icons all loaded, ms", last(steps, "icon loaded"))


def one_round(exe, config, at, results, quick_words):
    launched = time.perf_counter()
    copy = drive.TestCopy(exe, config, at)
    try:
        use = ProcessUse(copy.process)
        while first(steps := step_times(copy), "app list loaded") is None and time.perf_counter() - launched < 30:
            time.sleep(0.05)
        results.add("start: launcher ready, ms", first(steps, "launcher ready"))
        results.add("start: app list loaded, ms", first(steps, "app list loaded"))
        results.add("start: processor time, ms", use.cpu_ms())
        results.add("memory after start: working set, MB", use.memory_mb()[0])
        results.add("memory after start: private, MB", use.memory_mb()[1])

        copy.ask("show")
        results.add("first opening: first frame drawn, ms", first(step_times(copy), "frame drawn"))
        for _ in range(OPENINGS_PER_ROUND):
            copy.ask("hide")
            time.sleep(0.25)
            copy.ask("show")
            steps = step_times(copy)
            began, shown = first(steps, "showing began"), first(steps, "window shown")
            results.add("opening: waiting before it begins, ms", began)
            results.add("opening: reading the screen behind, ms", first(steps, "screen behind read") - first(steps, "window placed"))
            results.add("opening: window shown, ms", shown)
            results.add("opening: first frame drawn, ms", first(steps, "frame drawn", after=shown))

        cpu_before = use.cpu_ms()
        keys = 0
        for word in TYPED_WORDS:
            copy.ask("query ")
            for letter in word:
                time.sleep(BETWEEN_KEYS)
                copy.ask(f"type {letter}")
                keys += 1
                steps = step_times(copy)
                add_search_times(results, "key", steps)
                results.add("key: ranking apps, ms", frame_work_before(steps, "apps ranked"))
                results.add("key: ranking files, ms", frame_work_before(steps, "files ranked"))
                results.add("key: work per frame, ms", *frame_times(steps))
        results.add("key: processor time each, ms", (use.cpu_ms() - cpu_before) / keys)

        for word in quick_words:
            copy.ask("query ")
            copy.ask(f"type-every {KEY_INTERVAL_MS} {word}")
            add_search_times(results, "last key of a word typed quickly", step_times(copy))

        for _ in range(SCROLLS_PER_ROUND):
            copy.ask("scroll 340 420 400")
            results.add("scrolling: work per frame, ms", *frame_times(step_times(copy)))

        for name, command in [("shown", "query "), ("hidden", "hide")]:
            copy.ask(command)
            time.sleep(0.5)
            cpu_before = use.cpu_ms()
            time.sleep(IDLE_SECONDS)
            results.add(f"idle while {name}: processor time per second, ms", (use.cpu_ms() - cpu_before) / IDLE_SECONDS)
        results.add("memory after use: working set, MB", use.memory_mb()[0])
        results.add("memory after use: private, MB", use.memory_mb()[1])
    finally:
        copy.close()


def main():
    parser = argparse.ArgumentParser(usage=__doc__.replace("%", "%%"))
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--config")
    parser.add_argument("exes", nargs="*", default=[os.path.join(drive.PROJECT, "target", "release", "ferrulauncher.exe")])
    options = parser.parse_args()
    config = open(options.config, encoding="utf-8").read() if options.config else drive.DEFAULT_CONFIG
    exes = [os.path.abspath(exe) for exe in options.exes]
    results = [Results() for _ in exes]
    for number in range(options.rounds):
        words_at = number * QUICK_WORDS_PER_ROUND % len(QUICKLY_TYPED_WORDS)
        quick_words = QUICKLY_TYPED_WORDS[words_at:words_at + QUICK_WORDS_PER_ROUND]
        # Everything remembers recent searches, so each executable goes first in turn.
        in_turn = list(zip(exes, results))
        in_turn = in_turn[number % len(exes):] + in_turn[:number % len(exes)]
        for exe, result in in_turn:
            one_round(exe, config, drive.default_position(), result, quick_words)

    print(" " * 62 + "".join(f"{os.path.basename(os.path.dirname(exe)):>20}" for exe in exes))
    for name in results[0].values:
        print(f"{name:<62}" + "".join(f"{result.cell(name):>20}" for result in results))


if __name__ == "__main__":
    main()
