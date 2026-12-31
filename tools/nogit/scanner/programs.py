"""Is it the name of the program? One switch and one staging of 1,000 files by several programs, in turns.

  programs.py <one_write> <folder> <what the lines say about the scanner> [record]

<one_write>: or several of them, `name=program`, with a comma between them. SCANNER_ONLY: only these programs, with a semicolon between them.
SCANNER_TURNS: the turns that count (9; the first one of each program is not counted). SCANNER_FILES (10000), SCANNER_CHANGED (1000).
`record`: what the scanner says of one operation of each program, and for 20 files which scan was of which path, and when.
"""
import collections
import os
import statistics
import subprocess
import sys

from common import GIT, SCANNER, VERSION, Recording, Staging, Switching, clean_surroundings, git_under_another_name, one, times_of

engine, place, when, *more = sys.argv[1:]
place = clean_surroundings(place)
TURNS = int(os.environ.get("SCANNER_TURNS", "9"))
FILES, CHANGED = int(os.environ.get("SCANNER_FILES", "10000")), int(os.environ.get("SCANNER_CHANGED", "1000"))
PROGRAMS = {
    "git": [GIT],
    "git, named tig-copy": [git_under_another_name(place)],
    "git, core.fscache off": [GIT, "-c", "core.fscache=false"],
    "git, writeout-only": [GIT, "-c", "core.fsync=all", "-c", "core.fsyncMethod=writeout-only"],
    "git, everything flushed": [GIT, "-c", "core.fsync=all", "-c", "core.fsyncMethod=fsync"],
}
for number, ours in enumerate(engine.split(",")):
    name, _, program = ours.rpartition("=")
    PROGRAMS[name or "ours"] = os.path.abspath(program)
only = [name for name in os.environ.get("SCANNER_ONLY", "").split(";") if name]
PROGRAMS = {name: program for name, program in PROGRAMS.items() if not only or name in only}
print(f"{GIT}: {VERSION}; the scanner's processor time: {'read' if SCANNER and times_of(SCANNER) is not None else 'cannot be read'}", flush=True)


def measure(shape, name):
    found = {program: [] for program in PROGRAMS}
    names = list(PROGRAMS)
    for turn in range(TURNS + 1):
        for program in names[turn % len(names):] + names[:turn % len(names)]:
            shape.prepare()
            result = one(PROGRAMS[program], shape)[:4]
            found[program].append((*result, shape.after()))
    # (the operation and, right after it, one reading of the files that it wrote)
    sums = {program: statistics.median(turn[0] + turn[4] for turn in found[program][1:]) for program in names}
    middle = {program: [statistics.median(values) for values in zip(*found[program][1:])] for program in names}
    for program in names:
        took, inside, own, scanned, reading = middle[program]
        every = [turn[0] for turn in found[program]]
        print(f"EVIDENCE|scanner {when}|{name} changed={CHANGED} of {FILES}|{program}|turns={TURNS} ms={took:.0f} "
              f"range={min(every[1:]):.0f}-{max(every[1:]):.0f} first={every[0]:.0f} ratio_to_git={took / middle['git'][0]:.2f}"
              + (f" inside={inside:.0f}" if inside else "")
              + f" own_processor={own:.0f} scanner_processor={scanned:.0f} read_after={reading:.0f}"
              + f" with_reading={sums[program]:.0f} to_git={sums[program] / sums['git']:.2f}", flush=True)


def kind_of(path, shape):
    """What a scanned file is to the operation."""
    path, top = path.replace("\\", "/").lower(), shape.folder.split(":", 1)[-1].lower() + "/"
    if top not in path:
        return "outside the checkout"
    inside = path.split(top, 1)[1]
    if inside.startswith(".git/objects/"):
        return "a temporary object" if "tmp_" in inside else "an object"
    return "in .git" if inside.startswith(".git/") else "a file of the checkout"


def record(shape, name):
    for number, (program, command) in enumerate(PROGRAMS.items()):
        if program.startswith("git, ") and "tig-copy" not in program:
            continue
        shape.prepare()
        with Recording(f"{place}/recorded-{number}.etl") as recording:
            took, *_ = one(command, shape)
        shape.after()
        print(f"RECORDED|{name}|{program}|{took:.0f} ms", flush=True)
        if recording.scans is None:
            return
        counted, spent = collections.Counter(), collections.Counter()
        for scan in recording.scans:
            row = (os.path.basename(scan["program"].replace("\\", "/")), kind_of(scan["path"], shape), scan["reason"], scan["skipped"])
            counted[row] += 1
            spent[row] += scan["took"]
        for row, count in counted.most_common(12):
            print(f"  {count} scans, {spent[row] / 10000:.0f} ms|{'|'.join(row)}", flush=True)
        per_file = collections.defaultdict(list)
        for scan in recording.scans:
            if kind_of(scan["path"], shape) in ("a file of the checkout", "an object", "a temporary object"):
                per_file[scan["path"].lower()].append(scan)
        print(f"  paths with 1, 2, 3 ... scans: {sorted(collections.Counter(len(scans) for scans in per_file.values()).items())}", flush=True)
        if not per_file:
            continue
        begun = recording.scans[0]["begun"]
        paths = sorted(per_file)
        for path in paths[::max(1, len(paths) // 20)][:20]:
            told = "; ".join(f"at {(scan['begun'] - begun) / 10000:.1f} {scan['reason']} {scan['took'] / 10000:.1f} ms" for scan in per_file[path])
            print(f"  FILE|{path[-60:]}|{told}", flush=True)


for kind, name in ((Switching, "switch"), (Staging, "stage")):
    measure(kind(place, FILES, CHANGED), name)
if "record" in more:
    try:
        for kind, name in ((Switching, "switch"), (Staging, "stage")):
            record(kind(place, FILES, CHANGED), name)
    except (subprocess.TimeoutExpired, OSError, AssertionError) as error:
        print(f"the recording failed: {error}", flush=True)
