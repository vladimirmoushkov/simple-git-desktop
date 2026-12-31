"""Many old files, which Git has written and nobody has read since, are looked at and replaced: what does the virus scanner make of it?

  many_old_files.py <write_ways> <folder> <what the lines say about the scanner>

The engine looks at all the files before it changes the first one; then each is deleted and written anew. The rounds of a way are those
of one process, each over all the files. OLD_FILES (10000); OLD_TURNS: all of them count, and the line has each one (3).
"""
import os
import re
import statistics
import subprocess
import sys
import time

from common import checkout, clean_surroundings, git, path_of, quiet, scanner_time
from measured import seeds

program, place, when = os.path.abspath(sys.argv[1]), clean_surroundings(sys.argv[2]), sys.argv[3]
TURNS, FILES = int(os.environ.get("OLD_TURNS", "3")), int(os.environ.get("OLD_FILES", "10000"))
NEW = "create+write+stat-open+close"
WAYS = {
    "all looked at": "look",
    "all looked at for their attributes": "look-attributes",
    "replaced": f"held-delete+{NEW}",
    "all looked at, then replaced": f"look,held-delete+{NEW}",
    "all looked at for their attributes, then replaced": f"look-attributes,held-delete+{NEW}",
    "all looked at and left open, then replaced": f"look-keep,kept-delete+{NEW}",
    "all read, then replaced": f"read,held-delete+{NEW}",
    "all looked at, all read, then replaced (as the engine does it)": f"look,read,held-delete+{NEW}",
}
folder = checkout(place, FILES, 1)
files = [f"{folder}/{path_of(number)}" for number in range(FILES)]


def rest():
    """Waits until the scanner has nothing to do (3 minutes at most); ms until then."""
    begun = time.perf_counter()
    while time.perf_counter() - begun < 180:
        before = scanner_time()
        time.sleep(0.25)
        if scanner_time() - before < 0.03:
            return (time.perf_counter() - begun) * 1000
    print("(the scanner didn't come to rest in 3 minutes)", flush=True)
    return (time.perf_counter() - begun) * 1000


def one(steps):
    """The rounds, each with its ms and those of its tenths; the scanner's processor time until their end, and until it rests again;
    how long it went on."""
    for path in files:
        if os.path.exists(path):
            os.unlink(path)
    git(folder, "checkout", "-q", "-f", "--", ".")
    time.sleep(1.1)
    rest()
    begun = scanner_time()
    done = subprocess.run([program, folder, str(FILES), "4", "files", str(next(seeds)), steps], capture_output=True, text=True)
    until_end = scanner_time() - begun
    assert not done.returncode, (steps, done.stderr[:1000])
    rounds = [(float(took), tenths) for took, tenths in re.findall(r"^ms=([0-9.]+) tenths=(\S*)$", done.stdout, re.M)]
    assert len(rounds) == steps.count(",") + 1, done.stdout
    assert all(map(os.path.isfile, files)), "a file is missing"
    went_on = rest()
    return rounds, until_end * 1000, (scanner_time() - begun) * 1000, went_on


quiet()
found = {name: [] for name in WAYS}
for turn in range(TURNS):
    names = list(WAYS)
    for name in names[turn % len(names):] + names[:turn % len(names)]:
        found[name].append(one(WAYS[name]))
        rounds, *_ = found[name][-1]
        print(f"(turn {turn + 1}, {name}: {' + '.join(f'{took:.0f}' for took, _ in rounds)} ms)", flush=True)
for name, turns in found.items():
    totals = [sum(took for took, _ in rounds) for rounds, *_ in turns]
    middle = turns[totals.index(sorted(totals)[len(totals) // 2])]
    rounds = " then ".join(f"{statistics.median(took for took, _ in values):.0f}" for values in zip(*(rounds for rounds, *_ in turns)))
    print(f"MANY|scanner {when}|{FILES} files|{name}|turns={TURNS} ms={statistics.median(totals):.0f} "
          f"each_turn={','.join(f'{took:.0f}' for took in totals)} rounds={rounds} "
          f"scanner_processor={statistics.median(turn[1] for turn in turns):.0f} until_rest={statistics.median(turn[2] for turn in turns):.0f} "
          f"went_on={statistics.median(turn[3] for turn in turns):.0f}|tenths of the middle turn: "
          f"{' then '.join(tenths for _, tenths in middle[0])}|{WAYS[name]}", flush=True)
