"""Small files written in ways that differ in one step each, in turns, while the virus scanner is on.

  ways.py <write_ways> <folder> <what the lines say about the scanner>

For each way: the time of the writing, the scanner's processor time meanwhile, and how long it takes afterwards to read what was
written. (What Python calls for its row is in the table of calls.py.)
WAYS_TURNS: the turns that count (4); WAYS_FILES (1000); WAYS_ONLY: only the ways with one of these words in their name;
WAYS_MORE: more ways, `name=step+step+...`, with a comma between them (steps: write_ways.rs). WAYS_OBJECTS: only objects that are
written out to the drive one by one, as the engine does it, before and after patch 155 (third_party/libgit2-sys/README.md).
"""
import os
import shutil
import statistics
import sys
import time

from by_python import rewrite
from common import quiet, scanner_time
from measured import gone, read_folder, run, seeds, times_in

program, place, when = os.path.abspath(sys.argv[1]), os.path.realpath(sys.argv[2]), sys.argv[3]
WINDOWS = os.name == "nt"
TURNS, FILES = int(os.environ.get("WAYS_TURNS", "4")), int(os.environ.get("WAYS_FILES", "1000"))
os.makedirs(place, exist_ok=True)

NEW = "create+write+stat-open+close"
OURS = f"look+read-open+held-delete+{NEW}"
# (name, files or objects, steps, threads)
WAYS = [
    ("ours", "files", OURS, 4),
    ("the old file is not opened for reading", "files", f"look+held-delete+{NEW}", 4),
    ("the old file is opened once", "files", f"held-delete+{NEW}", 4),
    ("the old file is deleted by its name", "files", f"delete+{NEW}", 4),
    ("the old file is emptied and written", "files", "truncate+write+stat-open+close", 4),
    ("deleted by its name, nothing asked", "files", "delete+create+write+close", 4),
    ("no old file", "new files", NEW, 4),
    ("no old file, nothing written", "new files", "create+close", 4),
    ("made with reading", "files", "held-delete+create-reads+write+stat-open+close", 4),
    ("made without delete sharing", "files", "held-delete+create-share-3+write+stat-open+close", 4),
    ("made with delete access", "files", "held-delete+create-deletes+write+stat-open+close", 4),
    ("made with reading, without delete sharing", "files", "held-delete+create-reads-share-3+write+stat-open+close", 4),
    ("made without any sharing", "files", "held-delete+create-share-0+write+stat-open+close", 4),
    ("made as whatever is there", "files", "held-delete+truncate+write+stat-open+close", 4),
    ("written in two pieces", "files", "held-delete+create+write-halves+stat-open+close", 4),
    ("asked after closing", "files", "held-delete+create+write+close+stat-after", 4),
    ("temporary name", "files", "temp+write+stat-open+close+rename", 4),
    ("temporary name, renamed while open", "files", "temp-deletes+write+rename-held+stat-open+close", 4),
    ("times set", "files", "held-delete+create+write+times+stat-open+close", 4),
    ("flushed", "files", "held-delete+create+write+flush+stat-open+close", 4),
    ("opened again", "files", f"held-delete+{NEW}+read-open-after", 4),
    ("ours, 1 thread", "files", OURS, 1),
    ("ours, 2 threads", "files", OURS, 2),
    ("ours, 8 threads", "files", OURS, 8),
    ("the old file is opened once, 1 thread", "files", f"held-delete+{NEW}", 1),
    ("written by Python", "files", "python", 1),
    ("only opened for reading", "files", "read-open", 4),
    ("only looked at", "files", "look", 4),
    ("only deleted", "files", "held-delete", 4),
    ("objects: ours", "objects", "temp-above-readonly+write+close+rename", 4),
    ("objects: not read-only", "objects", "temp-above+write+close+rename", 4),
    ("objects: temporary name in the last folder", "objects", "temp-readonly+write+close+rename", 4),
    ("objects: renamed while open", "objects", "temp-deletes+write+rename-held+close", 4),
    ("objects: made at the last name", "objects", "create-readonly+write+close", 4),
    ("objects: ours, 1 thread", "objects", "temp-above-readonly+write+close+rename", 1),
    ("objects: all in one file", "objects", "one-file", 1),
]
OUT = "write+write-out"
WRITTEN_OUT = [
    (f"objects: {name}, {threads} thread{'s' if threads > 1 else ''}", "objects", steps, threads)
    for threads in (1, 4) for name, steps in (
        ("before the patch", f"temp-above-readonly+{OUT}+close+rename"),
        ("with the patch", f"temp-deletes-readonly+{OUT}+rename-held-new+close"),
        ("the patch, closed first", f"temp-readonly+{OUT}+close+rename"),
        ("made at the last name", f"create-readonly+{OUT}+close"),
        ("before the patch, not written out", "temp-above-readonly+write+close+rename"),
        ("with the patch, not written out", "temp-deletes-readonly+write+rename-held-new+close"),
        ("before the patch, each flushed", "temp-above-readonly+write+flush+close+rename"),
        ("with the patch, each flushed", "temp-deletes-readonly+write+flush+rename-held-new+close"),
    )
] + [("objects: all in one file", "objects", "one-file", 1)]
if os.environ.get("WAYS_OBJECTS"):
    WAYS = WRITTEN_OUT
for more in filter(None, os.environ.get("WAYS_MORE", "").split(",")):
    name, _, steps = more.partition("=")
    WAYS.append((name, "objects" if name.startswith("objects") else "files", steps, 4))
only = [word for word in os.environ.get("WAYS_ONLY", "").split(",") if word]
WAYS = [way for way in WAYS if not only or any(word in way[0] for word in only)]


def one(which, kind, steps, threads, files):
    """ms of the writing, ms of the scanner's processor time meanwhile, ms of reading everything afterwards, the tenths"""
    folder = os.path.join(place, "f")
    run(which if which != program else program, folder, files, 4, kind, next(seeds), "prepare")
    time.sleep(0.3)
    quiet()
    scanned = scanner_time()
    if steps == "python":
        said = f"ms={rewrite([os.path.join(above, name) for above, _, names in os.walk(folder) for name in names]):.1f} tenths="
    else:
        said = run(which, folder, files, threads, kind, next(seeds), steps)
    scanned = (scanner_time() - scanned) * 1000
    took, tenths = times_in(said)
    reading = read_folder(folder)
    gone(folder)
    return took, scanned, reading, tenths


def table(ways, files, turns):
    found = {way[0]: [] for way in ways}
    for turn in range(turns + 1):
        for name, kind, steps, threads in ways[turn % len(ways):] + ways[:turn % len(ways)]:
            found[name].append(one(program, kind, steps, threads, files))
    first = {}
    for name, kind, steps, threads in ways:
        took, scanned, reading, tenths = zip(*found[name][1:])
        middle = statistics.median(took)
        first.setdefault(kind.split()[-1], middle)
        print(f"WAY|scanner {when}|{files} {kind}|{name}|turns={turns} ms={middle:.0f} range={min(took):.0f}-{max(took):.0f} "
              f"each={middle / files:.2f} to_ours={middle / first[kind.split()[-1]]:.2f} scanner_processor={statistics.median(scanned):.0f} "
              f"read_after={statistics.median(reading):.0f} tenths={','.join(f'{statistics.median(tenth):.0f}' for tenth in zip(*tenths))}"
              f"|threads={threads} {steps}", flush=True)


table(WAYS, FILES, TURNS)
if os.environ.get("WAYS_OBJECTS"):
    for files, turns in (FILES // 10, 5), (FILES * 10, 1):
        table([way for way in WAYS if way[0] in (f"objects: {name} the patch, {threads}" for name in ("before", "with")
                                                 for threads in ("1 thread", "4 threads"))], files, turns)
elif not only:
    # how it grows with the number of files
    for files, turns in (FILES // 10, 5), (FILES * 3, 2), (FILES * 10, 1):
        table([way for way in WAYS if way[0] in ("ours", "the old file is opened once", "objects: ours")], files, turns)
    # a program that this disk has never seen: its first start, and the second one
    starts = []
    for number in range(TURNS + 1):
        new = os.path.join(place, f"new{number}" + (".exe" if WINDOWS else ""))
        shutil.copy(program, new)
        with open(new, "ab") as file:
            file.write(f"\n{number} {time.time_ns()}".encode())
        starts.append([one(new, "files", OURS, 4, FILES)[0] for _ in range(3)] if number % 2 else
                      [one(new, "objects", "temp-above-readonly+write+close+rename", 4, FILES)[0] for _ in range(3)])
        os.unlink(new)
    for kind, rows in (("objects", starts[::2]), ("files", starts[1::2])):
        print(f"STARTS|scanner {when}|{FILES} {kind}|a new copy of the program, ms of its starts 1, 2, 3: "
              + "; ".join(", ".join(f"{took:.0f}" for took in row) for row in rows), flush=True)
