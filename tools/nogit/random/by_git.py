"""The writes that the two scripts beside this ask of the engine, done by Git: the commands a person types.

`does(git, operation, folder)` answers as the example `one_write` does: `DONE`, `DONE stopped` for a cherry-pick that waits
for the person, or `STOP` with what Git says. `git(*args, stdin=None)` runs one command in `folder`.
"""
import os

PICK = ["-c", "core.editor=true", "cherry-pick"]
# (`{}` is the folder)
COMMANDS = {
    "commit": [["commit", "-m", "a message"]],
    "commit-merge": [["commit", "-m", "joined"]],
    "stash-push": [["stash", "push"]],
    "stash-push-untracked": [["stash", "push", "--include-untracked"]],
    "stash-drop": [["stash", "drop"]],
    "branch-create": [["switch", "--create", "new"]],
    "branch-delete": [["branch", "--delete", "side"]],
    "branch-rename": [["branch", "-m", "main", "renamed"]],
    "switch": [["switch", "side"]],
    "merge": [["merge", "--no-edit", "side"]],
    "merge-abort": [["merge", "--abort"]],
    "pull": [["pull", "--ff-only", "--no-rebase"]],
    "pick-abort": [[*PICK, "--abort"]],
    "worktree-add": [["worktree", "add", "{}-added", "side"]],
    "worktree-add-new": [["worktree", "add", "-b", "new", "{}-added", "side"]],
    "worktree-move": [["worktree", "move", "{}-linked", "{}-moved"]],
    "worktree-remove": [["worktree", "remove", "{}-linked"]],
    "submodule-add": [["submodule", "add", "{}-library", "library"]],
    "submodule-initialize": [["submodule", "update", "--init", "--recursive", "library"]],
    "submodule-recorded": [["submodule", "update", "--recursive", "library"]],
    "submodule-remove": [["submodule", "deinit", "--force", "library"], ["rm", "--quiet", "library"]],
    "submodule-sync": [["submodule", "sync", "--recursive", "library"]],
}


class Stop(Exception):
    pass


def ok(done):
    if done.returncode:
        raise Stop((done.stderr or done.stdout).decode(errors="replace"))
    return done.stdout.decode(errors="surrogateescape")


def asked(git, *args):
    """One line that Git answers, None when it finds nothing."""
    done = git(*args)
    return None if done.returncode else done.stdout.decode().strip()


def rows(git):
    """The files of the status: (code in the index, code in the working folder, path, old path, whether it can be staged)."""
    fields = iter(ok(git("status", "--porcelain=v2", "--untracked-files=all", "-z")).split("\0"))
    found = []
    for field in fields:
        kind, rest = field[:1], field[2:]
        if kind == "?":
            found.append(("?", "?", rest, None, True))
        elif kind in ("1", "2", "u"):
            words = rest.split(" ", {"1": 7, "2": 8, "u": 9}[kind])
            codes, module = words[0], words[1]
            old = next(fields) if kind == "2" else None
            can = kind == "u" or module[0] != "S" or codes[1] != "M" or module[1] == "C"
            found.append((codes[0], codes[1], words[-1], old, can))
    return found


def some(found, which):
    return {"all": found, "one": found[:1], "last": found[-1:]}[which]


def files(git, command, found, code):
    """`command` for the files, and for the old name of one that was renamed. (Without a file there is nothing to type, and
    the engine asks for one.)"""
    if not found:
        raise Stop("no file")
    paths = dict.fromkeys(name for row in found for name in (row[2], row[3] if row[code] == "R" else None) if name)
    ok(git("--literal-pathspecs", *command, "--pathspec-from-file=-", "--pathspec-file-nul",
           stdin="".join(path + "\0" for path in paths).encode(errors="surrogateescape")))


def undo(git):
    """The branch set to the parent and, with nothing staged, the index too (`git reset HEAD~1` has its own words for the
    reflog, unstages everything and has no way back from a first commit)."""
    head, parent = ok(git("rev-parse", "HEAD")).strip(), asked(git, "rev-parse", "--verify", "--quiet", "HEAD^1")
    staged = git("diff", "--cached", "--quiet", "--ita-invisible-in-index", head, "--").returncode == 1
    ok(git("update-ref", "-m", "save commit before undo", "ORIG_HEAD", head))
    to = ["-m", "undo last commit", "refs/heads/main", parent, head] if parent else ["-d", "refs/heads/main", head]
    ok(git("update-ref", *to))
    if not staged:
        ok(git("read-tree", *(["--reset", parent] if parent else ["--empty"])))


def squash(git):
    """The two newest commits made one."""
    head, _ = ok(git("rev-parse", "--verify", "HEAD")).strip(), ok(git("rev-parse", "--verify", "HEAD~1"))
    parent = asked(git, "rev-parse", "--verify", "--quiet", "HEAD~2")
    made = ok(git("commit-tree", "HEAD^{tree}", *(["-p", parent] if parent else []), "-F", "-", stdin=b"squashed")).strip()
    ok(git("update-ref", "-m", "squash selected commits", "refs/heads/main", made, head))


def stash(git, how):
    done = git("stash", how, "--index")
    if done.returncode and b"without --index" in done.stderr:
        # what was staged does not apply: nothing has changed, and the engine goes on without it by itself
        done = git("stash", how)
    ok(done)


def take(git, folder, side):
    """The first file in conflict: that side of it, or no file where the side has none."""
    entries = [entry.split("\t", 1) for entry in ok(git("ls-files", "--unmerged", "-z")).split("\0") if entry]
    path = entries[0][1]
    if any(name == path and what[-1] == {"ours": "2", "theirs": "3"}[side] for what, name in entries):
        ok(git("--literal-pathspecs", "checkout", "--" + side, "--", path))
    elif os.path.lexists(f"{folder}/{path}"):
        os.remove(f"{folder}/{path}")
    ok(git("--literal-pathspecs", "add", "-A", "--", path))


def pick(git, folder, args):
    """A cherry-pick, begun or gone on with: whether it waits for the person."""
    def left():
        at = f"{folder}/.git"
        commit = open(at + "/CHERRY_PICK_HEAD").read() if os.path.exists(at + "/CHERRY_PICK_HEAD") else None
        return (commit or os.path.exists(at + "/sequencer/todo")) and (commit, asked(git, "rev-parse", "HEAD"))
    before, tip = left(), asked(git, "rev-parse", "HEAD")
    done = git(*PICK, *args)
    now = left()
    if not done.returncode and not (before and now):
        return False
    if now and now not in (before, (None, tip)):
        return True
    if now and not before:
        ok(git("cherry-pick", "--quit"))  # an empty sequence, which Git leaves where it begins nothing
    ok(done)
    return True


def does(git, operation, folder):
    kind, _, rest = operation.partition("-")
    stopped = False
    try:
        if operation in COMMANDS:
            for command in COMMANDS[operation]:
                ok(git(*(word.replace("{}", folder) for word in command)))
        elif kind == "stage":
            files(git, ["add", "-A"], some([row for row in rows(git) if row[4]], rest), 1)
        elif kind == "unstage":
            files(git, ["restore", "--staged"], some([row for row in rows(git) if row[0] not in "?."], rest), 0)
        elif operation == "undo":
            undo(git)
        elif operation == "squash":
            squash(git)
        elif operation in ("stash-apply", "stash-pop"):
            stash(git, rest)
        elif kind == "take":
            take(git, folder, rest)
        elif operation in ("pick", "picks", "pick-continue", "pick-skip"):
            args = {"pick": ["side"], "picks": ["side~1", "side"]}.get(operation, ["--" + rest])
            stopped = pick(git, folder, args)
        else:
            raise SystemExit(f"no command of Git for {operation}")
    except Stop as said:
        return "STOP " + str(said).replace("\n", "\\n")
    return "DONE stopped" if stopped else "DONE"
