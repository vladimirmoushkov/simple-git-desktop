"""Everything is staged, beside `git add -A`, by the program with the change and by the one before it.

  stage_all.py build <checkout> <program>
  stage_all.py <with=checkout*program,before=checkout*program> <what the lines say about the scanner>

`build` compiles the test program `staging_speed` of a checkout and copies it to <program>. One row is measured by both, one right after
the other, and which is first alternates. STAGE_ALL_SIZES: the numbers of files, all of them are changed or new (1000 10000),
STAGE_ALL_TURNS: the pairs that count for each (9 3), STAGE_ALL_AGAIN: whether staged, unstaged and staged again is measured too, for
1,000 files. SGD_SPEED_REST_MS: the rest before each operation.
"""
import json
import os
import re
import shutil
import subprocess
import sys

if sys.argv[1] == "build":
    # (where cargo puts a test program is its own affair: it says it)
    command = [*os.environ.get("STAGE_ALL_CARGO", "cargo").split(), "test", "--no-run", "-p", "sgd_core", "--locked", "--release", "--test", "staging_speed"]
    done = subprocess.run([*command, "--message-format=json-render-diagnostics"], cwd=sys.argv[2], stdout=subprocess.PIPE, text=True, check=True)
    told = [json.loads(line) for line in done.stdout.splitlines() if line.startswith("{")]
    made = sorted({one["executable"] for one in told if one.get("executable") and one["target"]["name"] == "staging_speed"})
    assert len(made) == 1, made
    shutil.copy(made[0], sys.argv[3])
    print(f"{made[0]} -> {sys.argv[3]}")
    sys.exit(0)

from common import Watch, say_scanner, scanner_version  # noqa: E402 (it wants Git and the checkout's settings, the building doesn't)

STATES, PROGRAMS = {}, {}
for state in sys.argv[1].split(","):
    name, folder, program = re.fullmatch(r"(\w+)=(.+)\*(.+)", state).groups()
    STATES[name], PROGRAMS[name] = folder, os.path.abspath(program)
WHEN = sys.argv[2]
SIZES = [int(size) for size in os.environ.get("STAGE_ALL_SIZES", "1000 10000").split()]
TURNS = [int(turns) for turns in os.environ.get("STAGE_ALL_TURNS", "9 3").split()]
settings = {**os.environ, "SGD_SPEED_MAX": ""}
if os.name == "nt":
    # (the runner's own disk; the system's stands still for a second now and then)
    folder = os.path.join(os.environ["RUNNER_TEMP"], "t")
    os.makedirs(folder, exist_ok=True)
    settings.update(TEMP=folder, TMP=folder, PATH=os.environ["PATH"] + os.pathsep + r"C:\Program Files\Git\usr\bin")

version = subprocess.run([shutil.which("git"), "--version"], capture_output=True, text=True, check=True).stdout.strip()
print(version, flush=True)
assert version.startswith("git version 2.56.1"), "measured beside Git 2.56.1"



def turns_with(line, changes):
    """The turns of a line `EVIDENCE|turns ...` in which one of these moments (seconds of the day, UTC) was."""
    found = re.search(r"\|turns .* at=(\S+) until=(\S+) ", line)
    if not found:
        return []
    begun, end = found.groups()
    clock = [sum(int(part) * unit for part, unit in zip(at.split(":"), (3600, 60, 1))) for at in [*begun.split(","), end]]
    # (counted from the first one, so that midnight does no harm)
    after = [(at - clock[0]) % 86400 for at in clock]
    return [turn + 1 for turn in range(len(clock) - 1)
            if any(after[turn] <= (change - clock[0]) % 86400 <= after[turn + 1] for change in changes)]


rows = [("staging_everything_against_git", size, turns, ends) for size, turns in zip(SIZES, TURNS) for ends in ("", "crlf")]
if os.environ.get("STAGE_ALL_AGAIN"):
    rows.append(("staging_everything_again_against_git", 1000, TURNS[0], ""))
bad = []
for number, (test, files, turns, ends) in enumerate(rows):
    order = list(PROGRAMS)
    for state in order if number % 2 else order[::-1]:
        print(f"RUN|scanner {WHEN}|{state}|{test} files={files} ends={ends or 'as they are'}", flush=True)
        more = {"SGD_SPEED_FILES": str(files), "SGD_SPEED_CHANGED": str(files), "SGD_SPEED_REPS": str(turns)}
        say_scanner("before")
        surroundings = {**settings, **more, **({"SGD_SPEED_ENDS": ends} if ends else {})}
        # (as cargo starts it: in the folder of its package)
        version = scanner_version()
        with Watch() as watch:
            done = subprocess.run([PROGRAMS[state], "--ignored", "--nocapture", "--test-threads=1", "--exact", test], env=surroundings,
                                  cwd=os.path.join(STATES[state], "crates", "sgd_core"), capture_output=True, text=True, errors="replace")
        said = [line for line in (done.stdout + done.stderr).splitlines() if "EVIDENCE|" in line]
        for line in said:
            print(f"{state}|{line}", flush=True)
        if scanner_version() != version or watch.changes:
            print(f"THE SCANNER CHANGED IN THIS RUN|{state}|from {version}|to {scanner_version()}", flush=True)
        for line in said:
            for turn in turns_with(line, watch.changes):
                print(f"THE SCANNER CHANGED IN TURN {turn}|{state}|{line.split('|', 1)[1][:70]}", flush=True)
        say_scanner("after")
        if done.returncode or not any("|speed stage-" in line for line in said):
            print((done.stdout + done.stderr)[-3000:], flush=True)
            bad.append(f"{state} {test} {files} {ends}: exit {done.returncode}")
if bad:
    sys.exit("not all measured: " + ", ".join(bad))
