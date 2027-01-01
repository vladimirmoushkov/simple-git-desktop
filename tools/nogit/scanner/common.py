"""What the scripts beside this one share: Git and our small program, one operation by one of them, the scanner's processor time."""
import ctypes
import glob
import os
import random
import shutil
import stat
import subprocess
import threading
import time

WINDOWS = os.name == "nt"
EXE = ".exe" if WINDOWS else ""
INSTALLED = os.path.abspath("crates/sgd_core/tests/common/as_installed.gitconfig")
assert os.path.isfile(INSTALLED), INSTALLED


def clean_surroundings(place):
    """No settings of a person or of the machine; answers the folder as Git writes it."""
    os.makedirs(place + "/person", exist_ok=True)
    place = os.path.realpath(place).replace("\\", "/")
    open(place + "/person/config", "w").close()
    for name in [name for name in os.environ if name.startswith("GIT_")]:
        del os.environ[name]
    os.environ.update(GIT_CONFIG_GLOBAL=place + "/person/config", GIT_CONFIG_NOSYSTEM="1", GIT_TERMINAL_PROMPT="0", LC_ALL="C",
                      HOME=place + "/person", GIT_AUTHOR_NAME="A", GIT_AUTHOR_EMAIL="a@example.com", GIT_COMMITTER_NAME="A",
                      GIT_COMMITTER_EMAIL="a@example.com")
    return place


def said_by(*words):
    return subprocess.run(words, capture_output=True, text=True, check=True).stdout.strip()


def the_git():
    """Git itself, not the small program in `cmd` which only starts it."""
    found = shutil.which("git")
    program = os.path.join(os.path.dirname(os.path.dirname(said_by(found, "--exec-path"))), "bin", "git" + EXE)
    return program if os.path.isfile(program) else found


GIT = the_git()
VERSION = said_by(GIT, "--version")
assert VERSION.startswith("git version 2.56.1"), "measured beside Git 2.56.1"


def git_under_another_name(place):
    """The same bytes with the same libraries, in a folder of its own, as `tig-copy`."""
    folder = f"{place}/programs/other-name/mingw64/bin"
    program = f"{folder}/tig-copy{EXE}"
    if not os.path.exists(program):
        os.makedirs(folder)
        for library in glob.glob(glob.escape(os.path.dirname(GIT)) + "/*.dll"):
            shutil.copy(library, folder)
        shutil.copy(GIT, program)
    assert said_by(program, "--version") == VERSION
    return program


# ---------------------------------------------------------------------------------------------------- processor time


def times_of(handle):
    """Seconds of processor time of a process, also of one that has ended."""
    numbers = [ctypes.c_ulonglong() for _ in range(4)]
    if not ctypes.windll.kernel32.GetProcessTimes(ctypes.c_void_p(handle), *[ctypes.byref(number) for number in numbers]):
        return None
    return (numbers[2].value + numbers[3].value) / 1e7


SCANNER = {}  # (its processes: number to handle; it can be started anew, and work in a second one)


def look_for_scanner():
    """Whether a process of the scanner has come or gone since the last look is said."""
    if not WINDOWS:
        return
    listed = subprocess.run(["tasklist", "/FI", "IMAGENAME eq MsMpEng*", "/FO", "CSV", "/NH"], capture_output=True, text=True).stdout
    now = {int(line.split('","')[1]) for line in listed.splitlines() if line.startswith('"MsMpEng')}
    if now != set(SCANNER):
        print(f"(processes of the scanner: {sorted(now)}, before: {sorted(SCANNER)})", flush=True)
    ctypes.windll.kernel32.OpenProcess.restype = ctypes.c_void_p
    for number in now - set(SCANNER):
        SCANNER[number] = ctypes.windll.kernel32.OpenProcess(0x1000, False, number)  # (only its times may be asked)
    for number in set(SCANNER) - now:
        ctypes.windll.kernel32.CloseHandle(ctypes.c_void_p(SCANNER.pop(number)))


def scanner_time():
    return sum(times_of(handle) or 0.0 for handle in SCANNER.values() if handle)


def scanner_is_the_same():
    """Whether the processes that were seen last still run."""
    def runs(handle):
        code = ctypes.c_ulong()
        ctypes.windll.kernel32.GetExitCodeProcess(ctypes.c_void_p(handle), ctypes.byref(code))
        return code.value == 259
    return all(runs(handle) for handle in SCANNER.values() if handle)


class Watch:
    """Looks once in a second, while the block runs, whether the scanner was started anew: `changes` has the times (UTC, seconds of the
    day). It asks only for the end of a process that is known, which costs next to nothing."""

    def __enter__(self):
        self.changes, self.over = [], threading.Event()
        self.thread = threading.Thread(target=self.look, daemon=True)
        self.thread.start()
        return self

    def look(self):
        while WINDOWS and not self.over.wait(1):
            if not scanner_is_the_same():
                self.changes.append(int(time.time()) % 86400)
                look_for_scanner()

    def __exit__(self, *wrong):
        self.over.set()
        self.thread.join()


def scanner_version():
    """Its processes and which version it is, for the comparison of one turn with the next."""
    if not WINDOWS:
        return "no scanner here"
    script = ("$now = Get-MpComputerStatus; $all = foreach ($one in Get-Process MsMpEng*) { $one.Id }; "
              "\"process $(($all | Sort-Object) -join '+') program $($now.AMProductVersion) engine $($now.AMEngineVersion) "
              "signatures $($now.AntivirusSignatureVersion)\"")
    return subprocess.run(["powershell", "-NoProfile", "-Command", script], capture_output=True, text=True, errors="replace").stdout.strip()


def say_scanner(when):
    """Its processes with their processor time, and which version it is."""
    if not WINDOWS:
        return
    script = ("$now = Get-MpComputerStatus; $all = foreach ($one in Get-Process MsMpEng*) { \"$($one.Name) $($one.Id) $($one.CPU) s\" }; "
              "\"real time $($now.RealTimeProtectionEnabled)|engine $($now.AMEngineVersion)|program $($now.AMProductVersion)|"
              "signatures $($now.AntivirusSignatureVersion)|$($all -join ', ')\"")
    said = subprocess.run(["powershell", "-NoProfile", "-Command", script], capture_output=True, text=True, errors="replace").stdout
    print(f"SCANNER|{time.strftime('%H:%M:%S')}|{when}|{said.strip()}", flush=True)


look_for_scanner()


def quiet():
    """Waits until the scanner has nothing to do, and SCANNER_REST seconds before that: in some turns of 36t its processor time could
    not be read while it worked."""
    time.sleep(float(os.environ.get("SCANNER_REST", "0")))
    look_for_scanner()
    for _ in range(40):
        before = scanner_time()
        time.sleep(0.25)
        if scanner_time() - before < 0.03:
            return
    print("(the scanner didn't come to rest in 10 s)", flush=True)


# ---------------------------------------------------------------------------------------------------- the checkouts


def git(folder, *words, feed=None):
    done = subprocess.run([GIT, "-C", folder, *words], input=feed, capture_output=True)
    assert not done.returncode, (words, done.stderr.decode(errors="replace")[:2000])
    return done.stdout.decode().strip()


def path_of(number):
    return f"dir{number // 100:03}/sub{number % 3}/file{number:05}.txt"


LINES = int(os.environ.get("SCANNER_LINES", "0"))


def text_of(number, version):
    if LINES:  # (lines with something in each that is nowhere else, so that they are compressed as a source text is)
        words = random.Random(f"{number} {version}")
        return "".join(f"{words.getrandbits(48):012x} line {line} of file {number}: the quick brown fox {words.getrandbits(32):08x} jumps\n"
                       for line in range(LINES))
    return "".join(f"file {number} version {version} line {line}: the quick brown fox jumps over the lazy dog\n" for line in range(8))


def checkout(place, files, changed, is_loose=False):
    """`main`, and `side` where so many files are others. Everything is in one pack, as after a clone. `is_loose`: what `main` has is
    not, each of its contents is an object of its own; what only `side` has stays in a pack."""
    folder = f"{place}/checkout-{files}-{changed}" + ("-loose" if is_loose else "")
    if os.path.exists(folder):
        git(folder, "reset", "-q", "--hard")
        git(folder, "switch", "-q", "main")
        if not is_loose:
            no_loose_objects(folder)
        return folder
    git(place, "init", "-q", "-b", "main", folder)
    for name, value in {"gc.auto": "0", "maintenance.auto": "false", "core.autocrlf": "false"}.items():
        git(folder, "config", name, value)
    stream = ""
    for branch, count, version in (("main", files, 0), ("side", changed, 1)):
        stream += f"commit refs/heads/{branch}\n" + ("mark :1\n" if branch == "main" else "")
        stream += "committer A <a@example.com> 1700000000 +0000\ndata 1\nm\n" + ("from :1\n" if branch == "side" else "")
        for number in range(count):
            text = text_of(number, version)
            stream += f"M 100644 inline {path_of(number)}\ndata {len(text)}\n{text}\n"
    git(folder, "-c", "fastimport.unpackLimit=1", "fast-import", "--quiet", feed=stream.encode())
    if is_loose:
        held = [path for path in packs(folder) if path.endswith(".pack")]
        assert len(held) == 1, held
        with open(held[0], "rb") as file:
            content = file.read()
        for path in packs(folder):
            os.chmod(path, stat.S_IWRITE | stat.S_IREAD)
            os.unlink(path)
        git(folder, "unpack-objects", "-q", feed=content)
        others = git(folder, "rev-list", "--objects", "side", "--not", "main")
        git(folder, "pack-objects", "-q", ".git/objects/pack/pack", feed=(others + "\n").encode())
        git(folder, "prune-packed", "-q")
        assert len(loose_objects(folder)) > files and packs(folder)
    git(folder, "checkout", "-q", "-f", "main")
    return folder


def loose_objects(folder):
    return glob.glob(glob.escape(folder) + "/.git/objects/[0-9a-f][0-9a-f]/*")


def packs(folder):
    return glob.glob(glob.escape(folder) + "/.git/objects/pack/*")


def no_loose_objects(folder):
    for path in loose_objects(folder):
        os.chmod(path, stat.S_IWRITE | stat.S_IREAD)
        os.unlink(path)


def read_all(paths):
    begun = time.perf_counter()
    for path in paths:
        with open(path, "rb") as file:
            file.read()
    return (time.perf_counter() - begun) * 1000


class Shape:
    """An operation with the state it begins at and what is checked after it."""

    are_loose = False

    def __init__(self, place, files, changed):
        self.changed, self.folder = changed, checkout(place, files, changed, self.are_loose)
        self.files = [f"{self.folder}/{path_of(number)}" for number in range(changed)]


class Switching(Shape):
    words, operation = ["switch", "-q", "side"], "switch"

    def prepare(self):
        git(self.folder, "switch", "-q", "main")
        time.sleep(1.1)  # (no file is as young as the index)
        assert not git(self.folder, "status", "--porcelain")
        quiet()

    def after(self):
        spent = read_all(self.files)
        assert git(self.folder, "symbolic-ref", "HEAD") == "refs/heads/side" and not git(self.folder, "status", "--porcelain")
        return spent


class SwitchingLoose(Switching):
    """The contents of the old files are objects of their own."""
    are_loose = True


class Staging(Shape):
    words, operation = ["add", "-A"], "stage-all"
    version = int(time.time())  # (contents that were never on this disk)

    def __init__(self, *what):
        super().__init__(*what)
        self.old_packs = set(packs(self.folder))

    def prepare(self):
        git(self.folder, "reset", "-q")
        no_loose_objects(self.folder)
        for path in set(packs(self.folder)) - self.old_packs:
            os.chmod(path, stat.S_IWRITE | stat.S_IREAD)
            os.unlink(path)
        Staging.version += 1
        for number, path in enumerate(self.files):
            with open(path, "w", newline="") as file:
                file.write(text_of(number, Staging.version))
        time.sleep(1.1)
        read_all(self.files)
        quiet()

    def after(self):
        made, new_packs = loose_objects(self.folder), sorted(set(packs(self.folder)) - self.old_packs)
        # (each content is an object, or all of them are in one pack, which has an index)
        ends = [path.rsplit(".", 1)[1] for path in new_packs]
        assert (len(made), ends) in ((self.changed, []), (0, ["idx", "pack"])), (len(made), new_packs, self.changed)
        spent = read_all(made + new_packs)
        if new_packs:
            assert git(self.folder, "verify-pack", "-v", new_packs[0]).count(" blob ") == self.changed
        named = git(self.folder, "diff", "--cached", "--name-only").splitlines()
        assert len(named) == self.changed and not git(self.folder, "diff", "--name-only")
        return spent


def one(program, shape):
    """One operation by one program (a list: Git with its settings; a name: ours, `program*operation` for one that isn't the
    shape's). In ms: the whole process, the same as our
    program says it, its own processor time, the scanner's meanwhile. And the number of the process."""
    is_ours = isinstance(program, str)
    program, operation = (program.split("*") + [shape.operation])[:2] if is_ours else (program, shape.operation)
    command = [program] if is_ours else [*program, "-C", shape.folder, *shape.words]
    # (1.0.0-rc.1 starts Git, which has the settings that come with it)
    surroundings = {**os.environ, "SGD_TIMES": "1"} if is_ours and not os.path.basename(program).startswith("rc1") else \
        {**os.environ, "GIT_CONFIG_NOSYSTEM": "0", "GIT_CONFIG_SYSTEM": INSTALLED}
    scanned = scanner_time()
    begun = time.perf_counter()
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=surroundings)
    said, wrong = process.communicate(f"{operation} {shape.folder}\n".encode() if is_ours else b"")
    took = (time.perf_counter() - begun) * 1000
    scanned = (scanner_time() - scanned) * 1000
    own = (times_of(int(process._handle)) or 0.0) * 1000 if WINDOWS else 0.0
    inside = 0.0
    assert not process.returncode, (command, wrong.decode(errors="replace")[:2000])
    if is_ours:
        inside, _, said = said.decode(errors="replace").partition(" ")
        inside = int(inside) / 1000
        assert said.startswith("DONE"), (command, operation, said[:2000])
        shape.said = said[5:].strip()
    return took, inside, own, scanned, process.pid


# ---------------------------------------------------------------------------------------------------- the scanner's own recording


def powershell(script, timeout=600, **more):
    done = subprocess.run(["powershell", "-NoProfile", "-Command", script], capture_output=True, text=True, errors="replace",
                          env={**os.environ, **more}, timeout=timeout)
    if done.returncode or done.stderr.strip():
        print(f"(powershell: {done.stderr.strip()[:500]})", flush=True)
    return done.stdout


class Recording:
    """What the scanner says of its own work while the block runs: a list of scans, each a dict."""

    def __init__(self, path, seconds=35, ahead=15):
        self.path, self.seconds, self.ahead, self.scans = path.replace("/", os.sep), seconds, ahead, None

    def __enter__(self):
        script = f"New-MpPerformanceRecording -RecordTo $env:RECORDED -Seconds {self.seconds}"
        self.process = subprocess.Popen(["powershell", "-NoProfile", "-Command", script], stdin=subprocess.DEVNULL,
                                        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env={**os.environ, "RECORDED": self.path})
        time.sleep(self.ahead)
        return self

    def __exit__(self, *wrong):
        time.sleep(1)
        if self.process.poll() is not None:
            print("(the recording had ended before)", flush=True)
        said = self.process.communicate(timeout=300)[0].decode(errors="replace").strip()
        if not os.path.exists(self.path):
            print(f"(no recording: {said[-400:]})", flush=True)
            return
        script = r"""
$found = Get-MpPerformanceReport -Path $env:RECORDED -TopScans 200000 -Raw
foreach ($scan in $found.TopScans) {
  $begun = $scan.StartTime; if ($begun -is [datetime]) { $begun = $begun.ToFileTimeUtc() }
  $took = $scan.Duration; if ($took -is [timespan]) { $took = $took.Ticks }
  "$begun|$took|$($scan.Reason)|$($scan.SkipReason)|$($scan.ProcessPath)|$($scan.Path)"
}
"""
        names = ("begun", "took", "reason", "skipped", "program", "path")
        self.scans, lines = [], powershell(script, RECORDED=self.path).splitlines()
        for line in lines:
            parts = line.split("|", 5)
            if len(parts) == 6 and parts[0].isdigit():
                self.scans.append({**dict(zip(names, parts)), "begun": int(parts[0]), "took": int(parts[1] or 0)})
        if not self.scans:
            print(f"(the recording has no scan that can be read; {len(lines)} lines, the first: {lines[:1]})", flush=True)
        self.scans.sort(key=lambda scan: scan["begun"])
        os.unlink(self.path)
