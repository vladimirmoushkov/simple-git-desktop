"""Many old files, which Git has written and nobody has read since, are looked at and replaced: what does the virus scanner make of it?

  many_old_files.py <write_ways> <folder> <what the lines say about the scanner>

The engine looks at all the files before it changes the first one; then each is deleted and written anew. The rounds of a way are those
of one process, each over all the files. OLD_FILES (10000); OLD_TURNS: all of them count, and the line has each one (3). OLD_WAYS: only these ways, by their numbers (from 0 on).
"""
import os
import re
import statistics
import subprocess
import sys
import time

from common import checkout, clean_surroundings, git, look_for_scanner, path_of, quiet, say_scanner, scanner_time
from measured import seeds

program, place, when = os.path.abspath(sys.argv[1]), clean_surroundings(sys.argv[2]), sys.argv[3]
TURNS, FILES = int(os.environ.get("OLD_TURNS", "3")), int(os.environ.get("OLD_FILES", "10000"))
NEW = "create+write+stat-open+close"
WAYS = {
    "looked at for the attributes, then replaced": f"look-attributes,held-delete+{NEW}",
    "looked at for the attributes, asked who uses it, then replaced": f"look-users,held-delete+{NEW}",
    "looked at for the attributes, asked who uses it and whether we may delete it, then replaced": f"look-users-rights,held-delete+{NEW}",
    "left open, then replaced": f"look-keep,kept-delete+{NEW}",
}
wanted = os.environ.get("OLD_WAYS", "")
WAYS = {name: steps for number, (name, steps) in enumerate(WAYS.items()) if not wanted or str(number) in wanted.split()}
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
    told = " ".join(f"[{line}]" for line in done.stdout.splitlines() if not line.startswith("ms="))
    went_on = rest()
    return rounds, until_end * 1000, (scanner_time() - begun) * 1000, went_on, told


say_scanner("before")
quiet()
found = {name: [] for name in WAYS}
for turn in range(TURNS):
    names = list(WAYS)
    for name in names[turn % len(names):] + names[:turn % len(names)]:
        look_for_scanner()
        at = time.strftime("%H:%M:%S")
        found[name].append(one(WAYS[name]))
        rounds, until_end, until_rest, went_on, told = found[name][-1]
        print(f"TURN|{turn + 1}|{at}|{FILES}|{name}|{' + '.join(f'{took:.0f}' for took, _ in rounds)} ms|scanner_processor={until_end:.0f} "
              f"until_rest={until_rest:.0f} went_on={went_on:.0f}|first tenths: {' then '.join(tenths for _, tenths in rounds)}|{told}", flush=True)
say_scanner("after")
first = list(WAYS)[0]
for name, turns in found.items():
    totals = [sum(took for took, _ in rounds) for rounds, *_ in turns]
    middle = turns[totals.index(sorted(totals)[len(totals) // 2])]
    beside = [sum(took for took, _ in ours[0]) / sum(took for took, _ in theirs[0]) for ours, theirs in zip(turns, found[first])]
    rounds = " then ".join(f"{statistics.median(took for took, _ in values):.0f}" for values in zip(*(rounds for rounds, *_ in turns)))
    print(f"MANY|scanner {when}|{FILES} files|{name}|turns={TURNS} ms={statistics.median(totals):.0f} "
          f"each_turn={','.join(f'{took:.0f}' for took in totals)} "
          f"to_the_first_way={statistics.median(beside):.2f} by_turn={','.join(f'{ratio:.2f}' for ratio in beside)} rounds={rounds} "
          f"scanner_processor={statistics.median(turn[1] for turn in turns):.0f} until_rest={statistics.median(turn[2] for turn in turns):.0f} "
          f"went_on={statistics.median(turn[3] for turn in turns):.0f}|tenths of the middle turn: "
          f"{' then '.join(tenths for _, tenths in middle[0])}|{WAYS[name]}", flush=True)
