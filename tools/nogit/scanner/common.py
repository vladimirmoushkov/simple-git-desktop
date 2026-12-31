"""What the scripts beside this one share: Git and our small program, one operation by one of them, the scanner's processor time."""
import ctypes
import glob
import os
import shutil
import stat
import subprocess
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


def the_scanner():
    if not WINDOWS:
        return None
    listed = subprocess.run(["tasklist", "/FI", "IMAGENAME eq MsMpEng.exe", "/FO", "CSV", "/NH"], capture_output=True, text=True).stdout
    if "MsMpEng" not in listed:
        return None
    ctypes.windll.kernel32.OpenProcess.restype = ctypes.c_void_p
    return ctypes.windll.kernel32.OpenProcess(0x1000, False, int(listed.split('","')[1]))  # (only its times may be asked)


SCANNER = the_scanner()


def scanner_time():
    return (times_of(SCANNER) if SCANNER else None) or 0.0


def quiet():
    """Waits until the scanner has nothing to do."""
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


def text_of(number, version):
    return "".join(f"file {number} version {version} line {line}: the quick brown fox jumps over the lazy dog\n" for line in range(8))


def checkout(place, files, changed):
    """`main`, and `side` where so many files are others. Everything is in one pack."""
    folder = f"{place}/checkout-{files}-{changed}"
    if os.path.exists(folder):
        git(folder, "reset", "-q", "--hard")
        git(folder, "switch", "-q", "main")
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
    git(folder, "checkout", "-q", "-f", "main")
    return folder


def loose_objects(folder):
    return glob.glob(glob.escape(folder) + "/.git/objects/[0-9a-f][0-9a-f]/*")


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

    def __init__(self, place, files, changed):
        self.changed, self.folder = changed, checkout(place, files, changed)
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


class Staging(Shape):
    words, operation = ["add", "-A"], "stage-all"
    version = int(time.time())  # (contents that were never on this disk)

    def prepare(self):
        git(self.folder, "reset", "-q")
        no_loose_objects(self.folder)
        Staging.version += 1
        for number, path in enumerate(self.files):
            with open(path, "w", newline="") as file:
                file.write(text_of(number, Staging.version))
        time.sleep(1.1)
        read_all(self.files)
        quiet()

    def after(self):
        made = loose_objects(self.folder)
        assert len(made) == self.changed, (len(made), self.changed)
        spent = read_all(made)
        named = git(self.folder, "diff", "--cached", "--name-only").splitlines()
        assert len(named) == self.changed and not git(self.folder, "diff", "--name-only")
        return spent


def one(program, shape):
    """One operation by one program (a list: Git with its settings; a name: ours). In ms: the whole process, the same as our
    program says it, its own processor time, the scanner's meanwhile. And the number of the process."""
    is_ours = isinstance(program, str)
    command = [program] if is_ours else [*program, "-C", shape.folder, *shape.words]
    # (1.0.0-rc.1 starts Git, which has the settings that come with it)
    surroundings = {**os.environ, "SGD_TIMES": "1"} if is_ours and not os.path.basename(program).startswith("rc1") else \
        {**os.environ, "GIT_CONFIG_NOSYSTEM": "0", "GIT_CONFIG_SYSTEM": INSTALLED}
    scanned = scanner_time()
    begun = time.perf_counter()
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=surroundings)
    said, wrong = process.communicate(f"{shape.operation} {shape.folder}\n".encode() if is_ours else b"")
    took = (time.perf_counter() - begun) * 1000
    scanned = (scanner_time() - scanned) * 1000
    own = (times_of(int(process._handle)) or 0.0) * 1000 if WINDOWS else 0.0
    inside = 0.0
    assert not process.returncode, (command, wrong.decode(errors="replace")[:2000])
    if is_ours:
        inside, _, said = said.decode(errors="replace").partition(" ")
        inside = int(inside) / 1000
        assert said.startswith("DONE"), (command, shape.operation, said[:2000])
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
