"""Files are staged, unstaged and staged again: which step waits for the virus scanner the second time, and how long is it all?

  again.py <one_write> <folder> <what the lines say about the scanner>

1. WAY|: what is done to each object that is there already, one thing at a time, to objects that Git wrote a moment before: reading it,
   setting its times as it is done now (the "read only" off, opened for reading and writing, and back), setting them with nothing but
   the right to do so, asking for its name only. Each way has objects of its own.
2. CALLS|: Windows' own trace (Microsoft-Windows-Kernel-File) of the second staging by ours, with the time of each call.
3. ROW|: the second staging, in turns beside Git. "by each itself": ours stages, unstages and stages again in one process, as the app does, and
   Git with three commands. "written by Git": the first staging and the unstaging were Git's, for both. Then once more, unstaged and staged.
AGAIN_TURNS (7), AGAIN_CHANGED (1000).
"""
import collections
import ctypes
import os
import statistics
import subprocess
import sys
import time
from ctypes import wintypes

from common import GIT, INSTALLED, Staging, clean_surroundings, git, loose_objects, powershell, quiet, say_scanner, scanner_version

engine, place, when = sys.argv[1:]
engine, place = os.path.abspath(engine), clean_surroundings(place)
TURNS, CHANGED = int(os.environ.get("AGAIN_TURNS", "7")), int(os.environ.get("AGAIN_CHANGED", "1000"))
WITH_SETTINGS = {**os.environ, "GIT_CONFIG_NOSYSTEM": "0", "GIT_CONFIG_SYSTEM": INSTALLED}


class Engine:
    """Our program, kept open: it remembers what the app's process remembers."""

    def __init__(self, folder):
        self.folder = folder
        self.process = subprocess.Popen([engine], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env={**os.environ, "SGD_TIMES": "1"})

    def do(self, operation):
        begun = time.perf_counter()
        self.process.stdin.write(f"{operation} {self.folder}\n")
        self.process.stdin.flush()
        said = self.process.stdout.readline()
        took = (time.perf_counter() - begun) * 1000
        assert said.partition(" ")[2].startswith("DONE"), (operation, said[:2000])
        return took

    def __enter__(self):
        return self

    def __exit__(self, *wrong):
        self.process.stdin.close()
        self.process.wait()


def by_git(folder, *words):
    begun = time.perf_counter()
    subprocess.run([GIT, "-C", folder, *words], check=True, capture_output=True, env=WITH_SETTINGS)
    return (time.perf_counter() - begun) * 1000


# ---------------------------------------------------------------------------------------------------- one thing at a time

kernel = ctypes.WinDLL("kernel32", use_last_error=True)
kernel.CreateFileW.restype = wintypes.HANDLE
kernel.CreateFileW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
kernel.SetFileTime.argtypes = [wintypes.HANDLE, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p]
kernel.CloseHandle.argtypes = [wintypes.HANDLE]
kernel.GetFileAttributesW.argtypes = [wintypes.LPCWSTR]
kernel.GetFileAttributesW.restype = wintypes.DWORD
kernel.SetFileAttributesW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD]


def checked(done):
    if not done:
        raise ctypes.WinError(ctypes.get_last_error())


def set_times(path, rights):
    handle = kernel.CreateFileW(path, rights, 7, None, 3, 0x80, None)
    checked(handle not in (None, wintypes.HANDLE(-1).value))
    now = ctypes.c_ulonglong(time.time_ns() // 100 + 116444736000000000)
    checked(kernel.SetFileTime(handle, None, ctypes.byref(now), ctypes.byref(now)))
    checked(kernel.CloseHandle(handle))


def times_as_now(path):
    held = kernel.GetFileAttributesW(path)
    checked(kernel.SetFileAttributesW(path, held & ~1))
    set_times(path, 0x80000000 | 0x40000000)
    checked(kernel.SetFileAttributesW(path, held))


def times_only(path):
    set_times(path, 0x100)  # (FILE_WRITE_ATTRIBUTES)


def reading(path):
    with open(path, "rb") as file:
        file.read()


def name_only(path):
    checked(kernel.GetFileAttributesW(path) != 0xFFFFFFFF)


WAYS = {
    "read": [reading],
    "times as now": [times_as_now],
    "times, only the right to set them": [times_only],
    "name only": [name_only],
    "times as now, then read": [times_as_now, reading],
    "times with only that right, then read": [times_only, reading],
    "read, then times as now": [reading, times_as_now],
    "read, then times with only that right": [reading, times_only],
}


def ways(shape):
    found = {way: [] for way in WAYS}
    for turn in range(3):
        for way in list(WAYS)[turn:] + list(WAYS)[:turn]:
            shape.prepare()
            by_git(shape.folder, "add", "-A")
            by_git(shape.folder, "reset", "-q")
            quiet()
            paths = [path.replace("/", os.sep) for path in sorted(loose_objects(shape.folder))]
            assert len(paths) == shape.changed
            steps = []
            for step in WAYS[way]:
                each = []
                for path in paths:
                    begun = time.perf_counter()
                    step(path)
                    each.append((time.perf_counter() - begun) * 1000)
                steps.append((sum(each), statistics.median(each), max(each)))
            found[way].append(steps)
    for way, turns in found.items():
        for number, step in enumerate(WAYS[way]):
            took = [turn[number] for turn in turns]
            print(f"WAY|scanner {when}|{way}|step {number + 1}, {step.__name__}|{shape.changed} objects: "
                  f"{', '.join(f'{one[0]:.0f}' for one in took)} ms; the middle one of them {statistics.median(one[1] for one in took):.3f} ms, "
                  f"the longest {max(one[2] for one in took):.1f} ms", flush=True)


# ---------------------------------------------------------------------------------------------------- the trace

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


def trace(shape):
    shape.prepare()
    by_git(shape.folder, "add", "-A")
    by_git(shape.folder, "reset", "-q")
    quiet()
    path = f"{place}/again.etl".replace("/", os.sep)
    with Engine(shape.folder) as ours:
        subprocess.run(["logman", "start", "again", "-ets", "-p", "Microsoft-Windows-Kernel-File", "0x1FF0", "0xff", "-o", path,
                        "-bs", "1024", "-nb", "64", "256"], check=True, capture_output=True, text=True)
        time.sleep(2)
        try:
            took = ours.do("stage-all")
        finally:
            subprocess.run(["logman", "stop", "again", "-ets"], capture_output=True)
        process = ours.process.pid
    events = []
    for line in powershell(READ, TRACED=path, PROCESS=str(process)).splitlines():
        at, number, thread, *data = line.split("|")
        if at.isdigit():
            events.append((int(at), int(number), thread, dict(part.partition("=")[::2] for part in data)))
    os.unlink(path)
    print(f"CALLS|scanner {when}|the second staging of {shape.changed} files took {took:.0f} ms, {len(events)} events, "
          f"fields of an end: {next((sorted(data) for _, number, _, data in events if number == 24), None)}", flush=True)
    top = shape.folder.split(":", 1)[-1].lower() + "/.git/objects/"
    names, begun, spent, count, of_path, last = {}, {}, collections.Counter(), collections.Counter(), collections.defaultdict(list), {}
    for at, number, thread, data in events:
        call = data.get("Irp")
        if number == 24:
            if call in begun:
                start, kind, path = begun.pop(call)
                spent[kind] += at - start
                of_path[path].append((start, f"{kind}: {(at - start) / 10000:.2f} ms"))
            continue
        if number in (12, 30):
            names[data.get("FileObject")] = data.get("FileName", "").replace("\\", "/").lower()
        path = names.get(data.get("FileObject")) or data.get("FilePath", data.get("FileName", "")).replace("\\", "/").lower()
        is_object = top in path and len(path.rsplit("/", 1)[1]) > 20
        kind = f"{NAMES.get(number, number)} {'options ' + data['CreateOptions'] if 'CreateOptions' in data else ''}".strip()
        kind = ("an object: " if is_object else "other: ") + kind
        count[kind] += 1
        # (the time since this thread's last event: also what lies between two calls is seen)
        if is_object:
            of_path[path].append((at, f"{kind}, {(at - last.get(thread, at)) / 10000:.2f} ms after the thread's last event"))
        last[thread] = at
        if call:
            begun[call] = (at, kind, path)
    for kind, much in spent.most_common(14):
        print(f"  {much / 10000:9.1f} ms in {count[kind]} calls|{kind}", flush=True)
    for path in sorted(path for path in of_path if top in path and len(path.rsplit("/", 1)[1]) > 20)[:3]:
        print(f"  {path[-44:]}", flush=True)
        for at, said in sorted(of_path[path]):
            print(f"    {(at - events[0][0]) / 10000:9.2f}  {said}", flush=True)


# ---------------------------------------------------------------------------------------------------- the rows


def staged(shape):
    assert len(git(shape.folder, "diff", "--cached", "--name-only").splitlines()) == shape.changed


def row(shape, written_by_git):
    name = "written by Git" if written_by_git else "by each itself"
    found, version = {"git": [], "ours": []}, scanner_version()
    for turn in range(TURNS + 1):
        for who in ("git", "ours") if turn % 2 else ("ours", "git"):
            shape.prepare()
            with Engine(shape.folder) as ours:
                def do(operation):
                    return ours.do(f"{operation}-all") if who == "ours" else by_git(shape.folder, *(["add", "-A"] if operation == "stage" else ["reset", "-q"]))
                if written_by_git:
                    first = by_git(shape.folder, "add", "-A")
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
            assert len(loose_objects(shape.folder)) == shape.changed
            before, version = version, scanner_version()
            found[who].append((first, again, once_more))
            print(f"TURN|{turn}|{name}|{who}|first {first:.0f}, again {again:.0f}, once more {once_more:.0f} ms"
                  + ("" if before == version else f"|THE SCANNER CHANGED IN THIS TURN, it was: {before}, is: {version}"), flush=True)
    for number, step in enumerate(("first", "again", "once more")):
        middle = {who: statistics.median(turn[number] for turn in turns[1:]) for who, turns in found.items()}
        ranges = {who: f"{min(turn[number] for turn in turns[1:]):.0f}-{max(turn[number] for turn in turns[1:]):.0f}" for who, turns in found.items()}
        print(f"ROW|scanner {when}|{name}|{step}|{CHANGED} files|git {middle['git']:.0f} ms ({ranges['git']})|ours {middle['ours']:.0f} ms "
              f"({ranges['ours']})|ratio {middle['ours'] / middle['git']:.2f}|turns {TURNS}", flush=True)


say_scanner("before")
shape = Staging(place, CHANGED, CHANGED)
ways(shape)
row(shape, written_by_git=False)
row(shape, written_by_git=True)
try:
    trace(Staging(place, 200, 200))
except (subprocess.SubprocessError, OSError, AssertionError) as error:
    print(f"CALLS|failed: {error} {getattr(error, 'stderr', '')}", flush=True)
say_scanner("after")
