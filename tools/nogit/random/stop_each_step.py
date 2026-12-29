#!/usr/bin/env python3
"""Stops one write of the engine at each of its steps and looks at what is left.

A step is a system call that changes something below the repository's folder (Linux, strace). Each is run again with an error
in its place (`error`) and with the process killed there (`kill`). Then:

- the text of a stop does not say that nothing was changed when something was ("CLAIM"), and a `DONE` that is not what the
  write does otherwise is named ("QUIET", when the person is told nothing);
- nothing that the person had is gone: every file, staged content and commit is in a file, the index, a ref or a reflog
  ("LOST"), Git reads the repository ("BROKEN"), and no lock or temporary file is left after an error ("LEFT");
- the write is asked again, after the stale locks are gone: it ends as it would have without the stop, or "AGAIN" is told.

usage: stop_each_step.py <one_write> <scratch folder> [--only name,name] [--mode error,kill] [--locks]
`one_write` is the example of sgd_core of that name; git and strace are taken from PATH.
A step where the fault never came is told as NOT HIT. Beside other work that is more frequent, for the engine then uses its
helper threads more: such an operation is run again alone.
--locks: instead of stopping steps, holds each lock file in turn and compares with what Git leaves.
"""
import argparse, collections, hashlib, os, re, shutil, stat, subprocess, sys, time
import by_git

# (GIT_CONFIG_GLOBAL is a file of the scratch folder: `Run.prepare`)
ENV = dict(PATH=os.environ["PATH"], HOME="/nonexistent", GIT_CONFIG_NOSYSTEM="1", LC_ALL="C",
           GIT_AUTHOR_NAME="A", GIT_AUTHOR_EMAIL="a@example.invalid", GIT_COMMITTER_NAME="C",
           GIT_COMMITTER_EMAIL="c@example.invalid", GIT_OPTIONAL_LOCKS="0")
DATE = [1700000000]
WRITE_DATE = 1800000000


def git(d, *args, stdin=None, ok=True):
    e = dict(ENV, GIT_AUTHOR_DATE=f"{DATE[0]} +0000", GIT_COMMITTER_DATE=f"{DATE[0]} +0000")
    p = subprocess.run(["git", "-C", d, *args], input=stdin, env=e, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if ok and p.returncode:
        raise SystemExit(f"git {args} in {d}: {p.stderr.decode()}")
    return p


def out(d, *args):
    return git(d, *args, ok=False).stdout.decode(errors="replace")


def write(d, name, text):
    path = os.path.join(d, name)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as file:
        file.write(text)


def commit(d, message):
    DATE[0] += 10
    git(d, "add", "-A")
    git(d, "commit", "-qm", message)


LINES = "".join(f"line {n}\n" for n in range(1, 9))


def history(d, conflict=False, main_goes_on=True):
    """main and side leave a base: side edits a, removes b, adds new/n; main adds m (or edits a's same line)."""
    os.makedirs(d)
    git(d, "init", "-q", "-b", "main")
    write(d, "a", LINES)
    write(d, "b", "b\n")
    write(d, "keep/k", "k\n")
    commit(d, "base")
    git(d, "switch", "-qc", "side")
    write(d, "new/n", "n\n")
    commit(d, "side one")
    write(d, "a", LINES.replace("line 2", "side 2"))
    os.remove(d + "/b")
    commit(d, "side two")
    git(d, "switch", "-q", "main")
    if conflict:
        write(d, "a", LINES.replace("line 2", "main 2"))
    if main_goes_on or conflict:
        write(d, "m", "m\n")
        commit(d, "main one")


def mine(d):
    """What the person has beside it: an unstaged edit and an untracked file, neither in the way."""
    write(d, "keep/k", "k\nmine\n")
    write(d, "untracked", "mine too\n")


def dirty(d):
    write(d, "a", LINES + "mine\n")
    write(d, "staged", "staged\n")
    git(d, "add", "staged")
    os.remove(d + "/b")
    write(d, "untracked", "untracked\n")
    write(d, "folder/untracked", "untracked below\n")


def library(d):
    history(d + "-library")


def with_submodule(d, checked_out=True):
    library(d)
    history(d)
    git(d, "submodule", "--quiet", "add", d + "-library", "library")
    commit(d, "library")
    if not checked_out:
        git(d, "submodule", "--quiet", "deinit", "-f", "library")


def scenario(name):
    def add(function):
        SCENARIOS[name] = function
        return function
    return add


SCENARIOS = {}


def simple(name, operation=None, *steps, **kind):
    def prepare(d):
        history(d, **kind)
        for one in steps:
            one(d)
        return operation or name
    SCENARIOS[name] = prepare


def run_git(*args, ok=True):
    return lambda d: git(d, *args, ok=ok)


def two_more(d):
    write(d, "x", "x\n")
    commit(d, "x")
    write(d, "x", "x\ny\n")
    write(d, "y", "y\n")
    commit(d, "y")


def upstream(d):
    git(d, "config", "branch.main.note", "kept")
    git(d, "config", "branch.main.description", "text")


def resolve(d):
    write(d, "a", LINES.replace("line 2", "both 2"))
    git(d, "add", "a")


simple("stage-all", None, dirty)
simple("unstage-all", None, dirty, run_git("add", "-A"))
simple("commit", None, dirty)
simple("undo", None, two_more, mine)
simple("undo-packed", "undo", two_more, run_git("pack-refs", "--all"), mine)
simple("squash", None, two_more, mine)
simple("stash-push", None, dirty)
simple("stash-push-untracked", None, dirty)
simple("stash-apply", None, dirty, run_git("stash", "-qu"))
simple("stash-pop", None, dirty, run_git("stash", "-qu"))
simple("stash-pop-of-two", "stash-pop", mine, run_git("stash", "-q"), dirty, run_git("stash", "-qu"))
simple("stash-drop", None, dirty, run_git("stash", "-qu"), mine)
simple("stash-drop-of-two", "stash-drop", mine, run_git("stash", "-q"), dirty, run_git("stash", "-qu"))
simple("branch-create", None, mine)
simple("branch-delete", None, run_git("merge", "-q", "side"), run_git("config", "branch.side.note", "x"), mine)
simple("branch-delete-packed", "branch-delete", run_git("merge", "-q", "side"), run_git("pack-refs", "--all"), mine)
simple("branch-rename", None, upstream, mine)
simple("branch-rename-packed", "branch-rename", upstream, run_git("pack-refs", "--all"), mine)
simple("switch", None, mine)
simple("merge", None, mine)
simple("merge-forward", "merge", mine, main_goes_on=False)
simple("merge-conflict", "merge", mine, conflict=True)
simple("commit-merge", None, run_git("merge", "-q", "side", ok=False), resolve, mine, conflict=True)
simple("merge-abort", None, run_git("merge", "-q", "side", ok=False), mine, conflict=True)
simple("take-theirs", None, run_git("merge", "-q", "side", ok=False), mine, conflict=True)
simple("take-ours", None, run_git("merge", "-q", "side", ok=False), mine, conflict=True)
simple("pick", None, mine)
simple("picks", None, mine)
simple("pick-conflict", "pick", mine, conflict=True)
simple("pick-continue", None, run_git("cherry-pick", "side", "side~1", ok=False), resolve, mine, conflict=True)
simple("pick-skip", None, run_git("cherry-pick", "side", "side~1", ok=False), mine, conflict=True)
simple("pick-abort", None, run_git("cherry-pick", "side~1", "side", ok=False), mine, conflict=True)
simple("worktree-add", None, mine)
simple("worktree-add-new", None, mine)


@scenario("pull")
def _(d):
    history(d + "-origin")
    git(os.path.dirname(d), "clone", "-q", d + "-origin", d)
    git(d + "-origin", "merge", "-q", "side")
    mine(d)
    return "pull"


@scenario("pull-merge")
def _(d):
    SCENARIOS["pull"](d)
    write(d, "own", "own\n")
    git(d, "add", "own")
    git(d, "commit", "-qm", "own")
    git(d, "config", "pull.rebase", "false")
    return "pull"


for one in ("worktree-move", "worktree-remove"):
    def prepare(d, one=one):
        history(d)
        git(d, "worktree", "add", "-q", d + "-linked", "side")
        mine(d)
        return one
    SCENARIOS[one] = prepare


@scenario("submodule-add")
def _(d):
    library(d)
    history(d)
    mine(d)
    return "submodule-add"


for one, out_there in (("submodule-initialize", False), ("submodule-remove", True), ("submodule-sync", True)):
    def prepare(d, one=one, out_there=out_there):
        with_submodule(d, out_there)
        if one == "submodule-sync":
            git(d, "config", "submodule.library.url", d + "-elsewhere")
        mine(d)
        return one
    SCENARIOS[one] = prepare


@scenario("submodule-recorded")
def _(d):
    with_submodule(d)
    git(d + "/library", "switch", "-q", "--detach", "HEAD~1")
    mine(d)
    return "submodule-recorded"


# ------------------------------------------------------------------------------------------------------------ the state
STATE = ("MERGE_HEAD", "MERGE_MODE", "MERGE_MSG", "CHERRY_PICK_HEAD", "REVERT_HEAD", "sequencer/todo", "sequencer/head",
         "sequencer/abort-safety")


def checkouts(folder):
    """Every checkout below the scenario's folder: the repository, linked worktrees, submodules, the others beside it."""
    found = []
    for top, names, files in os.walk(folder):
        if ".git" in names or ".git" in files:
            found.append(top)
        names[:] = [n for n in names if n != ".git"]
    return sorted(found)


def files_of(d):
    found = {}
    for top, names, files in os.walk(d):
        names[:] = [n for n in names if n != ".git"]
        for name in files + [n for n in names if os.path.islink(os.path.join(top, n))]:
            if name == ".git":
                continue
            path = os.path.join(top, name)
            mode = os.lstat(path).st_mode
            data = os.readlink(path).encode() if stat.S_ISLNK(mode) else open(path, "rb").read()
            found[os.path.relpath(path, d)] = (bool(mode & 0o100), data)
    return found


def masked(text):
    return re.sub(r"> \d{9,} [+-]\d{4}", "> TIME", text)


def state(folder):
    """Everything a person could notice, by checkout."""
    told = {}
    for d in checkouts(folder):
        short = os.path.relpath(d, folder)
        git_dir = out(d, "rev-parse", "--absolute-git-dir").strip()
        read = lambda name: open(os.path.join(git_dir, name), errors="replace").read() if os.path.isfile(
            os.path.join(git_dir, name)) else None
        told[short] = {
            "HEAD": read("HEAD"),
            "refs": out(d, "for-each-ref", "--format=%(refname) %(objectname)"),
            "index": out(d, "ls-files", "-s"),
            "status": out(d, "status", "--porcelain", "-uall"),
            "files": repr(sorted(files_of(d).items())),
            "stashes": out(d, "stash", "list"),
            "config": read("config"),
            "in progress": repr([(n, read(n)) for n in STATE if read(n) is not None]),
        }
    return told


def quiet_state(folder):
    """What differs without being seen at once: ORIG_HEAD, AUTO_MERGE and the reflogs."""
    told = {}
    for top, _, files in os.walk(folder):
        if "/.git" in top + "/":
            for name in files:
                path = os.path.join(top, name)
                if name in ("ORIG_HEAD", "AUTO_MERGE") or "/logs/" in path:
                    told[os.path.relpath(path, folder)] = masked(open(path, errors="replace").read())
    return told


def blob(data):
    return hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()


def held(folder):
    """The ids of everything that can still be reached: files on the disk, the index, refs and reflogs."""
    ids = set()
    for d in checkouts(folder):
        ids.update(blob(data) for _, data in files_of(d).values())
        ids.update(line.split()[1] for line in out(d, "ls-files", "-s").splitlines())
        ids.update(line.split()[0] for line in out(d, "rev-list", "--objects", "--all", "--reflog").splitlines())
        ids.update(line.split()[0] for line in out(d, "rev-list", "--objects", "HEAD").splitlines())
    return ids


def leftovers(folder):
    found = []
    for top, _, files in os.walk(folder):
        for name in files:
            path = os.path.relpath(os.path.join(top, name), folder)
            if "/objects/" in path and not name.startswith("tmp"):
                continue
            if name.endswith(".lock") or "tmp" in name.lower() or "sgd" in name.lower():
                found.append(path)
    return sorted(found)


def broken(folder):
    said = []
    for d in checkouts(folder):
        for args in (["status", "--porcelain"], ["fsck", "--connectivity-only", "--no-dangling"]):
            p = git(d, *args, ok=False)
            if p.returncode:
                said.append(f"{os.path.relpath(d, folder)}: git {args[0]}: {p.stderr.decode()[:200].strip()}")
    return said


def differing(a, b):
    names = []
    for d in sorted(set(a) | set(b)):
        x, y = a.get(d, {}), b.get(d, {})
        names += [f"{d}:{k}" for k in sorted(set(x) | set(y)) if x.get(k) != y.get(k)]
    return names


# -------------------------------------------------------------------------------------------------------------- the runs
CALLS = ("openat,open,creat,write,pwrite64,rename,renameat,renameat2,unlink,unlinkat,rmdir,mkdir,mkdirat,link,linkat,symlink,"
         "symlinkat,ftruncate,truncate,chmod,fchmod,fchmodat,copy_file_range,sendfile")
ERRORS = {"write": "ENOSPC", "pwrite64": "ENOSPC", "copy_file_range": "ENOSPC", "sendfile": "ENOSPC", "mkdir": "ENOSPC",
          "ftruncate": "EIO"}


class Run:
    def __init__(self, ask, scratch):
        self.ask, self.top = ask, scratch
        self.work, self.keep, self.log = scratch + "/w", scratch + "/keep", scratch + "/strace"

    def clear(self, folder):
        if os.path.lexists(folder):
            subprocess.run(["chmod", "-R", "u+rwX", folder])
            shutil.rmtree(folder)

    def prepare(self, name):
        self.clear(self.top)
        os.makedirs(self.work)
        # (a submodule may come from a folder: for Git and for the engine)
        ENV["GIT_CONFIG_GLOBAL"] = self.top + "/settings"
        write(self.top, "settings", '[protocol "file"]\n\tallow = always\n')
        DATE[0] = 1700000000
        self.operation = SCENARIOS[name](self.work + "/repo")
        for d in checkouts(self.work):
            git(d, "status", "--porcelain")
        subprocess.run(["cp", "-a", self.work, self.keep], check=True)
        # The run that counts the steps has to make the same calls as those that stop at them. A file written a moment ago
        # is read once more, so all of them become an hour older (the settings: by their change time, so the second has to
        # pass); and the engine makes its own settings folder in its first run.
        for folder, _, names in os.walk(self.top, topdown=False):
            for path in [os.path.join(folder, name) for name in names] + [folder]:
                then = os.lstat(path).st_mtime_ns - 3600 * 10**9
                os.utime(path, ns=(then, then), follow_symlinks=False)
        self.fresh()
        self.ours()
        time.sleep(1.1)
        self.fresh()

    def fresh(self):
        self.clear(self.work)
        subprocess.run(["cp", "-a", self.keep, self.work], check=True)
        # The copies are other files than those the index knows: `git merge --abort` would stop at them.
        for d in checkouts(self.work):
            git(d, "update-index", "-q", "--refresh", ok=False)

    def gits(self):
        """The same write by Git."""
        folder, DATE[0] = self.work + "/repo", WRITE_DATE
        return by_git.does(lambda *args, stdin=None: git(folder, *args, stdin=stdin, ok=False), self.operation, folder)

    def ours(self, inject=None, trace=False):
        line = f"{self.operation} {self.work}/repo\n"
        command = [self.ask]
        if trace or inject:
            command = ["strace", "-f", "-y", "-s", "0", "-o", self.log, "-e", "trace=" + CALLS]
            command += ["-e", "inject=" + inject] if inject else []
            command += [self.ask]
        e = dict(ENV, GIT_AUTHOR_DATE=f"{WRITE_DATE} +0000", GIT_COMMITTER_DATE=f"{WRITE_DATE} +0000")
        try:
            p = subprocess.run(command, input=line, env=e, capture_output=True, text=True, errors="replace", timeout=60)
        except subprocess.TimeoutExpired:
            return "HANGS"
        text = p.stdout.strip()
        return text or f"DIED {p.returncode} {p.stderr[-300:]}"

    def calls(self):
        """The calls in strace's list that name something in the folder: call, its number, the paths, the line."""
        counts = collections.Counter()
        for line in open(self.log, errors="replace"):
            match = re.match(r"(\d+)\s+(\w+)\((.*)", line)
            if not match:
                continue
            process, call, rest = match.groups()
            counts[process, call] += 1
            if self.work in rest:
                paths = [p.replace(self.work + "/", "") for p in re.findall(re.escape(self.work) + r"[^\">]*", rest)]
                yield call, counts[process, call], " -> ".join(dict.fromkeys(paths)), rest

    def steps(self):
        writes = lambda call, rest: call not in ("openat", "open") or re.search(r"O_WRONLY|O_RDWR|O_CREAT", rest)
        return list(dict.fromkeys(step[:3] for step in self.calls() if " = -1 " not in step[3] and writes(step[0], step[3])))

    def hit(self, call, at, path):
        """Whether the fault came, and at the step it was meant for."""
        with open(self.log, errors="replace") as log:
            came = any("INJECTED" in line or "killed by" in line for line in log)
        first = plain(path).split(" -> ")[0]
        return came and any((c, n) == (call, at) and plain(p).split(" -> ")[0] == first for c, n, p, _ in self.calls())


def plain(path):
    path = re.sub(r"objects/[0-9a-f]{2}(/[0-9a-f]{38})?", "objects/..", path)
    path = re.sub(r"modules/\.s[0-9a-f]+-", "modules/.s#-", path)
    return re.sub(r"\b[0-9a-f]{8,}\b|[0-9]{3,}|tmp_obj\w+|\.sgd\w*|_git2_\w+", "#", path)


def stop_each(run, name, modes, tell):
    run.prepare(name)
    before, had = state(run.work), held(run.work)
    # (the engine gives work to helper threads now and then: the most frequent of five lists counts)
    lists = []
    for _ in range(5):
        run.fresh()
        text = run.ours(trace=True)
        lists.append(run.steps())
    same = lambda steps: [(call, at, plain(path)) for call, at, path in steps]
    steps = max(lists, key=lambda steps: sum(same(steps) == same(other) for other in lists))
    whole, whole_quiet, gone = state(run.work), quiet_state(run.work), had - held(run.work)
    if not text.startswith(("DONE", "STOP")) or not steps:
        tell(f"{name}: does not run: {text[:300]}")
        return
    if text.startswith("STOP"):
        print(f"-- {name} ends with: {text[:200]}")

    # (a merge that ends in a conflict stops with the same words each time)
    def done(said, end=text):
        return said.startswith("DONE") or said == end

    print(f"-- {name}: {len(steps)} steps, {len(set(plain(s[2]) for s in steps))} names; changes {differing(before, whole)}",
          flush=True)
    for call, at, path in steps:
        for mode in modes:
            fault = "signal=KILL" if mode == "kill" else "error=" + ERRORS.get(call, "EACCES")
            label = f"{name} | {mode} {call} {plain(path)}"
            for _ in range(20):
                run.fresh()
                text = run.ours(f"{call}:{fault}:when={at}")
                if run.hit(call, at, path):
                    break
            else:
                tell(f"{label} | NOT HIT")
                continue
            now = state(run.work)
            changed, unlike = differing(before, now), differing(now, whole)
            left = leftovers(run.work)
            if mode == "error":
                if re.search("nothing was changed|did not go ahead", text, re.I) and changed:
                    tell(f"{label} | CLAIM {changed} | {text[:400]}")
                if done(text) and not text.startswith(("DONE NOTICE", "DONE stopped")) and unlike:
                    tell(f"{label} | QUIET {unlike} | {text[:200]}")
                elif done(text) and differing({"": quiet_state(run.work)}, {"": whole_quiet}):
                    tell(f"{label} | QUIET-LOG {differing({'': quiet_state(run.work)}, {'': whole_quiet})}")
                if text.startswith(("DIED", "HANGS")):
                    tell(f"{label} | {text[:400]}")
                if changed and unlike and not done(text):
                    tell(f"{label} | HALF changed {changed}, missing {unlike} | {text[:400]}")
                # (a file whose own removal is what fails cannot but stay)
                left = [p for p in left if not (call.startswith("unlink") and p in path)]
                if left:
                    tell(f"{label} | LEFT {[plain(p) for p in left]}")
            lost = (had - held(run.work)) - gone
            if lost:
                kinds = [f"{i[:8]} {out(run.work + '/repo', 'cat-file', '-t', i).strip()}" for i in sorted(lost)]
                tell(f"{label} | LOST {kinds} | {text[:300]}")
            if mode == "kill":
                for lock in left:
                    if lock.endswith(".lock"):
                        os.remove(os.path.join(run.work, lock))
            bad = broken(run.work)
            if bad:
                tell(f"{label} | BROKEN {bad} | {text[:200]}")
            if not unlike:
                continue
            again = run.ours()
            after = state(run.work)
            missing = differing(after, whole)
            if missing or not done(again):
                tell(f"{label} | AGAIN after {changed or 'nothing'}: {missing} | {again[:300]}")
            lost = (had - held(run.work)) - gone
            if lost:
                tell(f"{label} | LOST-AGAIN {sorted(i[:8] for i in lost)} | {again[:300]}")


LOCKS = ("HEAD.lock", "index.lock", "refs/heads/main.lock", "refs/heads/side.lock", "refs/heads/new.lock",
         "refs/heads/renamed.lock", "refs/stash.lock", "packed-refs.lock", "config.lock", "ORIG_HEAD.lock", "MERGE_HEAD.lock",
         "CHERRY_PICK_HEAD.lock", "AUTO_MERGE.lock", "refs/remotes/origin/main.lock")


def hold_locks(run, name, tell):
    run.prepare(name)
    before, had = state(run.work), held(run.work)
    run.ours()
    whole, gone = state(run.work), had - held(run.work)
    run.fresh()
    run.gits()
    # (the order of the lines in a new submodule's configuration is no difference)
    lines = lambda told: {d: dict(parts, config=sorted((parts["config"] or "").split("\n"))) for d, parts in told.items()}
    if unlike := differing(lines(whole), lines(state(run.work))):
        tell(f"{name} | without a lock | UNLIKE Git's {unlike}")
    for lock in LOCKS:
        told = {}
        for who in ("git", "ours"):
            run.fresh()
            path = f"{run.work}/repo/.git/{lock}"
            os.makedirs(os.path.dirname(path), exist_ok=True)
            open(path, "w").close()
            text = run.gits() if who == "git" else run.ours()
            stayed = os.path.exists(path)
            if stayed:
                os.remove(path)
            told[who] = (text, state(run.work), stayed)
            left = leftovers(run.work)
        (theirs, git_left, _), (ours, by_us, stayed) = told["git"], told["ours"]
        label = f"{name} | held {lock}"
        changed = differing(before, by_us)
        if not stayed:
            tell(f"{label} | the lock of another program was removed")
        if re.search("nothing was changed|did not go ahead", ours, re.I) and changed:
            tell(f"{label} | CLAIM {changed} | {ours[:400]}")
        if ours.startswith("DONE") and differing(by_us, whole):
            tell(f"{label} | QUIET {differing(by_us, whole)} | git {theirs[:120]}")
        if left:
            tell(f"{label} | LEFT {left}")
        if changed and not ours.startswith("DONE"):
            tell(f"{label} | HALF changed {changed}, unlike Git's {differing(by_us, git_left)} | git {theirs[:160]} | {ours[:400]}")
        if ours[:4] != theirs[:4]:
            tell(f"{label} | git {theirs[:160]!r}, ours {ours[:260]!r}, git changed {differing(before, git_left)}")
        lost = (had - held(run.work)) - gone
        if lost:
            tell(f"{label} | LOST {sorted(lost)}")
        if differing(by_us, whole):
            again = run.ours()
            if differing(state(run.work), whole):
                tell(f"{label} | AGAIN {differing(state(run.work), whole)} | {again[:300]}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("ask")
    parser.add_argument("scratch")
    parser.add_argument("--only")
    parser.add_argument("--mode", default="error,kill")
    parser.add_argument("--locks", action="store_true")
    given = parser.parse_args()
    run = Run(os.path.abspath(given.ask), os.path.abspath(given.scratch) + "/stop-each-step")
    seen = collections.Counter()

    def tell(line):
        seen[line] += 1
        if seen[line] == 1:
            print(line.replace(run.work, "."), flush=True)

    names = given.only.split(",") if given.only else list(SCENARIOS)
    for name in names:
        if given.locks:
            hold_locks(run, name, tell)
        else:
            stop_each(run, name, given.mode.split(","), tell)
    print(f"{len(names)} scenarios, {len(seen)} lines")
    run.clear(run.top)


if __name__ == "__main__":
    main()
