"""What a program does to a few files, call by call, with the scans of the virus scanner between them.

  calls.py <one_write> <folder> [with the scanner]

A small checkout (200 files, 20 of them change). The calls come from Windows' own trace (provider Microsoft-Windows-Kernel-File). It
does not tell which rights a file was opened with; the rest of an opening it does (options, attributes, sharing).
"""
import collections
import contextlib
import os
import subprocess
import sys
import time

from common import GIT, Recording, Staging, Switching, clean_surroundings, git, git_under_another_name, one, powershell

engine, place, *more = sys.argv[1:]
place = clean_surroundings(place)
# (the first trace of all had hardly a call of its process in it, on two machines: so Git comes twice)
PROGRAMS = {"git, the first trace": [GIT], "git": [GIT], "git, named tig-copy": [git_under_another_name(place)], "ours": os.path.abspath(engine)}
PYTHON = [sys.executable, os.path.join(os.path.dirname(os.path.abspath(__file__)), "by_python.py")]
FILES = 3  # (so many files, and so many objects, are shown)
# (opening, new file, cleanup, close, read, write, set, delete, rename, flush, query; the numbers of the provider's manifest)
NAMES = {12: "open", 30: "open new", 13: "cleanup", 14: "close", 15: "read", 16: "write", 17: "set", 18: "set delete", 19: "set rename",
         20: "list", 21: "flush", 22: "query", 23: "control", 26: "deleted", 27: "renamed", 28: "linked"}
SHOWN = ("CreateOptions", "CreateAttributes", "ShareAccess", "InfoClass", "IOSize", "IOFlags", "FilePath")
READ = r"""
$wanted = [int]$env:PROCESS
Get-WinEvent -Path $env:TRACED -Oldest | Where-Object { $_.ProcessId -eq $wanted } | ForEach-Object {
  $event = [xml]$_.ToXml()
  $data = foreach ($part in $event.Event.EventData.Data) { "$($part.Name)=$($part.'#text')" }
  "$($_.TimeCreated.ToFileTimeUtc())|$($_.Id)|$($data -join '|')"
}
"""


class Rewriting(Switching):
    """The same files written by Python; HEAD stays."""

    def __init__(self, *what):
        super().__init__(*what)
        self.words = [str(self.changed)]

    def after(self):
        assert len(git(self.folder, "diff", "--name-only").splitlines()) == self.changed
        git(self.folder, "reset", "-q", "--hard")


def traced(command, shape, path):
    """The operation's calls: (time, kind, what the event says)."""
    path = path.replace("/", os.sep)
    # (all but the ends of the operations: 0x40)
    subprocess.run(["logman", "start", "calls", "-ets", "-p", "Microsoft-Windows-Kernel-File", "0x1FB0", "0xff", "-o", path,
                    "-bs", "1024", "-nb", "64", "256"], check=True, capture_output=True, text=True)
    time.sleep(2)
    try:
        *_, process = one(command, shape)
    finally:
        subprocess.run(["logman", "stop", "calls", "-ets"], capture_output=True)
    calls = []
    for line in powershell(READ, TRACED=path, PROCESS=str(process)).splitlines():
        when, number, *data = line.split("|")
        if when.isdigit():
            calls.append((int(when), int(number), dict(part.partition("=")[::2] for part in data)))
    if not calls:
        print(f"(no call of process {process} in the trace; its first events:)", flush=True)
        print(powershell("Get-WinEvent -Path $env:TRACED -Oldest -MaxEvents 3 | Format-List ProcessId, Id, ProviderName, Message", TRACED=path))
    os.unlink(path)
    return calls


def show(name, program, calls, scans, shape):
    names, of_path, are_open = {}, collections.defaultdict(list), set()
    for when, number, data in calls:
        file = data.get("FileObject")
        kind = NAMES.get(number, str(number))
        if number in (12, 30):
            named = data.get("FileName", "").replace("\\", "/").lower()
            if number == 30 and file in are_open and names.get(file) == named:
                kind = "(it is a new file)"  # (the second event of one opening)
            names[file] = named
            are_open.add(file)
        elif number == 13:
            are_open.discard(file)
        path = names.get(data.get("FileObject")) or data.get("FilePath", "").replace("\\", "/").lower()
        said = " ".join(f"{field}={data[field]}" for field in SHOWN if field in data and not (field == "FilePath" and number not in (26, 27, 28)))
        of_path[path].append((when, f"{kind} {said}".strip()))
    for scan in scans:
        path = scan["path"].replace("\\", "/").lower()
        for known in list(of_path):
            if known and path.split(":", 1)[-1] in known:
                of_path[known].append((scan["begun"], f"SCAN {scan['reason']} {scan['took'] / 10000:.1f} ms ({scan['skipped']})"))
    top = shape.folder.split(":", 1)[-1].lower()
    files = sorted(path for path in of_path if top in path and path.endswith(".txt"))
    objects = sorted(path for path in of_path if top + "/.git/objects/" in path and len(os.path.basename(path)) > 20)
    # which opening of a file a scan belongs to: the last one before the scan began
    belongs = collections.Counter()
    for path in files + objects:
        opening, count = "before any opening", 0
        for _, call in sorted(of_path[path]):
            if call.startswith("open"):
                count += 1
                opening = f"opening {count} ({call})"
            elif call.startswith("SCAN"):
                belongs["an object" if path in objects else "a file", opening, call.split()[1]] += 1
    print(f"CALLS|{name}|{program}|{len(calls)} calls, {len(scans)} scans|per file of the checkout: "
          f"{collections.Counter(tuple(call.split()[0] for _, call in sorted(of_path[path]) if not call.startswith('SCAN')) for path in files).most_common(3)}",
          flush=True)
    for (what, opening, reason), count in belongs.most_common(12):
        print(f"  {count} scans {reason} of {what}, {opening}", flush=True)
    begun = min((when for when, *_ in calls), default=0)
    for path in dict.fromkeys(files[:FILES] + objects[:FILES] + objects[-FILES:]):
        print(f"  {path[-70:]}", flush=True)
        for when, call in sorted(of_path[path]):
            print(f"    {(when - begun) / 10000:9.2f} ms  {call[:220]}", flush=True)


for kind, name, programs in ((Switching, "switch", PROGRAMS), (Staging, "stage", PROGRAMS), (Rewriting, "rewrite", {"Python": PYTHON})):
    shape = kind(place, 200, 20)
    for number, (program, command) in enumerate(programs.items()):
        try:
            shape.prepare()
            with Recording(f"{place}/scans-{number}.etl") if more else contextlib.nullcontext() as recording:
                calls = traced(command, shape, f"{place}/calls-{number}.etl")
            shape.after()
            show(name, program, calls, (recording.scans or []) if more else [], shape)
        except (subprocess.SubprocessError, OSError, AssertionError) as error:
            print(f"CALLS|{name}|{program}|failed: {error} {getattr(error, 'stderr', '') or getattr(error, 'stdout', '')}", flush=True)
