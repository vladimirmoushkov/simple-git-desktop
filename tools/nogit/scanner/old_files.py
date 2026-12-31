"""Which opening of an old file, which Git has written and nobody has read since, makes the virus scanner look at it?

  old_files.py <write_ways> <folder> <what the lines say about the scanner>

Git checks out 1,000 files; then each of them is opened, or replaced, in one way. (In ways.py the program had written the old files
itself.) OLD_TURNS: the turns that count (4); OLD_FILES (1000).
"""
import os
import statistics
import sys
import time

from common import checkout, clean_surroundings, git, path_of, quiet, scanner_time
from measured import run, seeds, times_in

program, place, when = os.path.abspath(sys.argv[1]), clean_surroundings(sys.argv[2]), sys.argv[3]
TURNS, FILES = int(os.environ.get("OLD_TURNS", "4")), int(os.environ.get("OLD_FILES", "1000"))
NEW = "create+write+stat-open+close"
WAYS = {
    "only the name is asked": "stat",
    "only opened for its attributes": "look-attributes",
    "only opened with the right to delete": "look",
    "only opened for reading": "read-open",
    "only read": "read",
    "deleted through the open file": "held-delete",
    "deleted by its name": "delete",
    "looked at, then deleted": "look+held-delete",
    "looked at for its attributes, then deleted": "look-attributes+held-delete",
    "replaced": f"held-delete+{NEW}",
    "looked at, then replaced": f"look+held-delete+{NEW}",
    "looked at for its attributes, then replaced": f"look-attributes+held-delete+{NEW}",
    "looked at, read, then replaced": f"look+read+held-delete+{NEW}",
    "looked at, opened, read, then replaced": f"look+read-open+read+held-delete+{NEW}",
    "all looked at first, then replaced": ("look", f"held-delete+{NEW}"),
    "all looked at for their attributes first, then replaced": ("look-attributes", f"held-delete+{NEW}"),
}
folder = checkout(place, FILES, 1)
files = [f"{folder}/{path_of(number)}" for number in range(FILES)]


def one(steps):
    """ms of each round over the files, and the scanner's processor time until the end of the last one"""
    for path in files:
        if os.path.exists(path):
            os.unlink(path)
    git(folder, "checkout", "-q", "-f", "--", ".")
    time.sleep(1.1)
    quiet()
    scanned = scanner_time()
    rounds = (steps,) if isinstance(steps, str) else steps
    took = [times_in(run(program, folder, FILES, 4, "files", next(seeds), one_round))[0] for one_round in rounds]
    return took, (scanner_time() - scanned) * 1000


found = {name: [] for name in WAYS}
for turn in range(TURNS + 1):
    names = list(WAYS)
    for name in names[turn % len(names):] + names[:turn % len(names)]:
        found[name].append(one(WAYS[name]))
for name, turns in found.items():
    rounds = [statistics.median(values) for values in zip(*(took for took, _ in turns[1:]))]
    all_of_it = [sum(took) for took, _ in turns[1:]]
    print(f"OLD|scanner {when}|{FILES} files|{name}|turns={TURNS} ms={statistics.median(all_of_it):.0f} "
          f"range={min(all_of_it):.0f}-{max(all_of_it):.0f} rounds={', '.join(f'{took:.0f}' for took in rounds)} "
          f"scanner_processor={statistics.median(scanned for _, scanned in turns[1:]):.0f}|{WAYS[name]}", flush=True)
