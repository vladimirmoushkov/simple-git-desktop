"""Files are staged, unstaged and staged again, in turns by Git and by several of our programs; and which calls are left.

  again.py <name=one_write,name=one_write> <folder> <what the lines say about the scanner>

ROW|: the second staging. "by each itself": ours stages, unstages and stages again in one process, as the app does, and Git with three commands.
"written by Git": the first staging and the unstaging were Git's, for all. Then once more, unstaged and staged. Ours reads the list of changes before
each staging, as the app does when it refreshes; "alone" is the staging without that, by its own words (SGD_CORE_TRACE).
CALLS|: Windows' own trace (Microsoft-Windows-Kernel-File) of the second staging of 200 files by the last program, with the time of each kind of call.
AGAIN_TURNS (9), AGAIN_CHANGED (1000).
"""
import collections
import os
import statistics
import subprocess
import sys
import time

from common import GIT, INSTALLED, Staging, clean_surroundings, git, loose_objects, packs, powershell, quiet, say_scanner, scanner_version

named, place, when = sys.argv[1:]
PROGRAMS = {name: os.path.abspath(program) for name, _, program in (one.partition("=") for one in named.split(","))}
place = clean_surroundings(place)
TURNS, CHANGED = int(os.environ.get("AGAIN_TURNS", "9")), int(os.environ.get("AGAIN_CHANGED", "1000"))
WITH_SETTINGS = {**os.environ, "GIT_CONFIG_NOSYSTEM": "0", "GIT_CONFIG_SYSTEM": INSTALLED}


class Engine:
    """Our program, kept open: it remembers what the app's process remembers."""

    def __init__(self, program, folder):
        self.folder, self.alone = folder, 0.0
        self.words = open(f"{place}/words.txt", "w+", encoding="utf-8", errors="replace")
        self.process = subprocess.Popen([program], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.words, text=True,
                                        env={**os.environ, "SGD_TIMES": "1", "SGD_CORE_TRACE": "1"})

    def do(self, operation):
        begun = time.perf_counter()
        self.process.stdin.write(f"{operation} {self.folder}\n")
        self.process.stdin.flush()
        said = self.process.stdout.readline()
        took = (time.perf_counter() - begun) * 1000
        assert said.partition(" ")[2].startswith("DONE"), (operation, said[:2000])
        self.words.seek(0)
        ends = [line for line in self.words.read().splitlines() if line.startswith("stage: index written at ")]
        self.alone = float(ends[-1].split(" at ")[1].split()[0]) if ends else 0.0
        return took

    def __enter__(self):
        return self

    def __exit__(self, *wrong):
        self.process.stdin.close()
        self.process.wait()
        self.words.close()


def by_git(folder, *words):
    begun = time.perf_counter()
    subprocess.run([GIT, "-C", folder, *words], check=True, capture_output=True, env=WITH_SETTINGS)
    return (time.perf_counter() - begun) * 1000


NAMES = {12: "open", 30: "open new", 13: "cleanup", 14: "close", 15: "read", 16: "write", 17: "set", 18: "set delete", 19: "set rename",
         20: "list", 21: "flush", 22: "query", 23: "control", 24: "END", 26: "deleted", 27: "renamed", 28: "linked"}
READ = r"""
$wanted = [int]$env:PROCESS
Get-WinEvent -Path $env:TRACED -Oldest | Where-Object { $_.ProcessId -eq $wanted } | ForEach-Object {
  $event = [xml]$_.ToXml()
  $data = foreach ($part in $event.Event.EventData.Data) { "$($part.Name)=$($part.'#text')" }
  "$($_.TimeCreated.ToFileTimeUtc())|$($_.Id)|$($_.ThreadId)|$($data -join '|')"
}
"""


def where(path, top):
    """What a file is to the staging, without its name."""
    if top not in path:
        return "outside the checkout"
    inside = path.split(top, 1)[1]
    if inside.startswith(".git/objects/pack"):
        return "the packs"
    if inside.startswith(".git/objects/"):
        return "an object" if len(inside.rsplit("/", 1)[-1]) > 20 else "the object folders"
    if inside.startswith(".git"):
        return f"in .git: {inside[5:40]}"
    return "a file of the checkout" if inside.endswith(".txt") else "a folder, or .gitattributes, .gitignore"


def trace(shape, written_by_git):
    shape.prepare()
    if written_by_git:
        by_git(shape.folder, "add", "-A")
        by_git(shape.folder, "reset", "-q")
    path = f"{place}/again.etl".replace("/", os.sep)
    with Engine(list(PROGRAMS.values())[-1], shape.folder) as ours:
        if not written_by_git:
            ours.do("stage-all")
            ours.do("unstage-all")
        quiet()
        subprocess.run(["logman", "start", "again", "-ets", "-p", "Microsoft-Windows-Kernel-File", "0x1FF0", "0xff", "-o", path,
                        "-bs", "1024", "-nb", "64", "256"], check=True, capture_output=True, text=True)
        time.sleep(2)
        try:
            took = ours.do("stage-all")
        finally:
            subprocess.run(["logman", "stop", "again", "-ets"], capture_output=True)
        process, alone = ours.process.pid, ours.alone
    events = []
    for line in powershell(READ, TRACED=path, PROCESS=str(process)).splitlines():
        at, number, thread, *data = line.split("|")
        if at.isdigit():
            events.append((int(at), int(number), thread, dict(part.partition("=")[::2] for part in data)))
    os.unlink(path)
    top = shape.folder.split(":", 1)[-1].lower() + "/"
    names, begun, spent, count = {}, {}, collections.Counter(), collections.Counter()
    for at, number, _, data in events:
        call = data.get("Irp")
        if number == 24:
            if call in begun:
                start, kind = begun.pop(call)
                spent[kind] += at - start
            continue
        if number in (12, 30):
            names[data.get("FileObject")] = data.get("FileName", "").replace("\\", "/").lower()
        path = names.get(data.get("FileObject")) or data.get("FilePath", data.get("FileName", "")).replace("\\", "/").lower()
        kind = f"{where(path, top)}: {NAMES.get(number, number)}"
        count[kind] += 1
        if call:
            begun[call] = (at, kind)
    print(f"CALLS|scanner {when}|{'written by Git' if written_by_git else 'by itself'}|the second staging of {shape.changed} files took {took:.0f} ms, "
          f"alone {alone:.0f}, {sum(count.values())} calls", flush=True)
    for kind, much in count.most_common(30):
        print(f"  {much:6} calls {spent[kind] / 10000:9.1f} ms|{kind}", flush=True)


def staged(shape):
    """Everything is staged, and each content is there once: as a file of its own, or in one new pack."""
    assert len(git(shape.folder, "diff", "--cached", "--name-only").splitlines()) == shape.changed
    made, new = len(loose_objects(shape.folder)), sorted(path.rsplit(".", 1)[1] for path in set(packs(shape.folder)) - shape.old_packs)
    assert (made, new) in ((shape.changed, []), (0, ["idx", "pack"])), (made, new)


def row(shape, written_by_git):
    name = "written by Git" if written_by_git else "by each itself"
    found, version = {who: [] for who in ("git", *PROGRAMS)}, scanner_version()
    order = list(found)
    for turn in range(TURNS + 1):
        for who in order[turn % len(order):] + order[:turn % len(order)]:
            shape.prepare()
            with Engine(PROGRAMS.get(who, next(iter(PROGRAMS.values()))), shape.folder) as ours:
                def do(operation):
                    if who != "git":
                        return ours.do(f"{operation}-all"), ours.alone
                    return (by_git(shape.folder, *(["add", "-A"] if operation == "stage" else ["reset", "-q"])),) * 2
                if written_by_git:
                    first = (by_git(shape.folder, "add", "-A"),) * 2
                    by_git(shape.folder, "reset", "-q")
                else:
                    first = do("stage")
                    do("unstage")
                quiet()
                again = do("stage")
                staged(shape)
                do("unstage")
                quiet()
                once_more = do("stage")
                staged(shape)
            before, version = version, scanner_version()
            found[who].append((first, again, once_more))
            print(f"TURN|{turn}|{name}|{who}|" + ", ".join(f"{step} {whole:.0f} (alone {alone:.0f})" for step, (whole, alone) in zip(("first", "again", "once more"), found[who][-1]))
                  + ("" if before == version else f"|THE SCANNER CHANGED IN THIS TURN, it was: {before}, is: {version}"), flush=True)
    for number, step in enumerate(("first", "again", "once more")):
        middle = {who: [statistics.median(turn[number][part] for turn in turns[1:]) for part in (0, 1)] for who, turns in found.items()}
        ranges = {who: f"{min(turn[number][0] for turn in turns[1:]):.0f}-{max(turn[number][0] for turn in turns[1:]):.0f}" for who, turns in found.items()}
        print(f"ROW|scanner {when}|{name}|{step}|{CHANGED} files|git {middle['git'][0]:.0f} ms ({ranges['git']})"
              + "".join(f"|{who} {middle[who][0]:.0f} ms ({ranges[who]}), ratio {middle[who][0] / middle['git'][0]:.2f}, alone {middle[who][1]:.0f}, ratio {middle[who][1] / middle['git'][0]:.2f}"
                        for who in PROGRAMS) + f"|turns {TURNS}", flush=True)


say_scanner("before")
shape = Staging(place, CHANGED, CHANGED)
row(shape, written_by_git=False)
row(shape, written_by_git=True)
if os.name == "nt":
    for written_by_git in (False, True):
        try:
            trace(Staging(place, 200, 200), written_by_git)
        except (subprocess.SubprocessError, OSError, AssertionError) as error:
            print(f"CALLS|failed: {error} {getattr(error, 'stderr', '')}", flush=True)
say_scanner("after")
