"""What ends the time in which writing small files is quick while the virus scanner is on, and what brings it back?

  rests.py <write_ways> <folder> <what the lines say about the scanner>

So many new files are written, something happens, and as many others are written: by the same process, or by a second one. This is
for knowing only. Nothing in the program waits, or is spread over processes, because of what comes out here.
RESTS_TURNS: the turns that count (3); RESTS_FILES (1000).
"""
import os
import statistics
import subprocess
import sys
import time

from common import quiet, scanner_time
from measured import gone, read_folder, run, seeds, times_in

program, place, when = os.path.abspath(sys.argv[1]), os.path.realpath(sys.argv[2]), sys.argv[3]
TURNS, FILES = int(os.environ.get("RESTS_TURNS", "3")), int(os.environ.get("RESTS_FILES", "1000"))
STEPS = "create+write+stat-open+close"
os.makedirs(place, exist_ok=True)


def rest(seconds):
    return lambda _: time.sleep(seconds)


def rest_and_read(seconds):
    def wait(folder):
        time.sleep(seconds)
        return read_folder(folder)
    return wait


def deleted(folder):
    for above, _, names in os.walk(folder):
        for name in names:
            os.unlink(os.path.join(above, name))


# (what happens between the two, in the same process or not, is the time of it told)
CASES = {
    "nothing": (rest(0), True),
    "2 s of rest": (rest(2), True),
    "5 s of rest": (rest(5), True),
    "30 s of rest": (rest(30), True),
    "60 s of rest": (rest(60), True),
    "they are read": (read_folder, True),
    "5 s of rest, then they are read": (rest_and_read(5), True),
    "they are deleted": (deleted, True),
    "nothing, another process": (rest(0), False),
    "5 s of rest, another process": (rest(5), False),
}


def one(between, is_same):
    """ms of the first files, of what happens, of the second files; and the scanner's processor time from the beginning to the end."""
    folder = os.path.join(place, "f")
    run(program, folder, FILES * 2, 4, "new files", next(seeds), "prepare")
    time.sleep(0.3)
    quiet()
    scanned = scanner_time()
    command = [program, folder, str(FILES), "4", "new files", str(next(seeds)), STEPS, "again"]
    if is_same:
        process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        first = times_in(process.stdout.readline())[0]
    else:
        first = times_in(run(program, folder, FILES, 4, "new files", next(seeds), STEPS))[0]
    begun = time.perf_counter()
    told = between(folder)
    happened = told if told is not None else (time.perf_counter() - begun) * 1000
    if is_same:
        process.stdin.write("\n")
        process.stdin.flush()
        second = times_in(process.stdout.readline())[0]
        assert not process.wait()
    else:
        beside = os.path.join(place, "g")
        run(program, beside, FILES, 4, "new files", next(seeds), "prepare")
        second = times_in(run(program, beside, FILES, 4, "new files", next(seeds), STEPS))[0]
        gone(beside)
    scanned = (scanner_time() - scanned) * 1000
    gone(folder)
    quiet()
    time.sleep(1)
    return first, happened, second, scanned


found = {name: [] for name in CASES}
for turn in range(TURNS + 1):
    names = list(CASES)
    for name in names[turn % len(names):] + names[:turn % len(names)]:
        found[name].append(one(*CASES[name]))
for name, turns in found.items():
    first, happened, second, scanned = (statistics.median(values) for values in zip(*turns[1:]))
    every = ", ".join(f"{turn[2]:.0f}" for turn in turns)
    print(f"RESTS|scanner {when}|{FILES} files, {name}, {FILES} more|turns={TURNS} first={first:.0f} between={happened:.0f} "
          f"second={second:.0f} (each turn: {every}) scanner_processor={scanned:.0f}", flush=True)
