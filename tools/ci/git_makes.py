"""What Git does when it makes, moves or removes something in a folder on a share. Only Git is asked.

python git_makes.py [--other-owner] <git> [<name>=<letter> ...]
A letter leads to the top of C:, such as connected=S: after `net use S: \\\\localhost\\C$`, or subst=T: after `subst T: C:\\`.
--other-owner lets Git take every folder for somebody else's: to try this script where no share is.
Everything is made in a temporary folder of its own, which is removed at the end.
"""
import os
import subprocess
import sys
import tempfile

ARGS = sys.argv[1:]
OTHER_OWNER = "--other-owner" in ARGS
ARGS = [arg for arg in ARGS if arg != "--other-owner"]
GIT = ARGS[0] if ARGS else "git"
LETTERS = [arg.split("=", 1) for arg in ARGS[1:]]
WINDOWS = os.name == "nt"
DISK = 2 if WINDOWS else 0  # the length of `C:`
KEEP = {k: v for k, v in os.environ.items() if not k.upper().startswith("GIT_")}


def slashes(path):
    return path.replace("\\", "/")


def there(folder):
    """What is in a folder now: its names, and how many files are in each folder of it."""
    if not os.path.lexists(folder):
        return "nothing"
    names = []
    for name in sorted(os.listdir(folder)):
        path = os.path.join(folder, name)
        if os.path.isdir(path):
            name += "/(%d)" % sum(len(files) for _, _, files in os.walk(path))
        names.append(name)
    return " ".join(names[:6]) + (" .." if len(names) > 6 else "") or "an empty folder"


class Rows:
    def __init__(self, top):
        self.top = top
        self.cases = 0
        self.count = 0
        self.failed = []
        self.refused_here = []

    def run(self, allowed, at, args, asked=True):
        """Git with a global file of its own that allows these folders."""
        settings = os.path.join(self.top, "settings")
        with open(settings, "w", encoding="utf-8", newline="\n") as file:
            file.write("[user]\n\tname = a\n\temail = a@example.com\n[init]\n\tdefaultBranch = main\n")
            for place in allowed:
                file.write('[safe]\n\tdirectory = "%s"\n' % place)
        env = dict(KEEP, GIT_CONFIG_GLOBAL=settings, GIT_CONFIG_NOSYSTEM="1", GIT_TERMINAL_PROMPT="0", LC_ALL="C")
        if asked and OTHER_OWNER:
            env["GIT_TEST_ASSUME_DIFFERENT_OWNER"] = "1"
        command = [GIT] + (["-C", at] if at else []) + args
        return subprocess.run(command, env=env, cwd=self.top, capture_output=True, timeout=120)

    def must(self, at, *args):
        """A step of the fixture: everything is allowed."""
        done = self.run(["*"], at, list(args), asked=False)
        if done.returncode:
            raise RuntimeError("%s: %s" % (" ".join(args), done.stderr.decode("utf-8", "replace").strip()))
        return done.stdout.decode("utf-8", "replace").strip()

    def ask(self, what, spelling, entry, at, args, look=None, listed=False):
        """One row. `entry` is (its name, the folders), `look` a folder whose content is told after it."""
        self.count += 1
        done = self.run(entry[1], at, args)
        said = [
            line
            for line in done.stderr.decode("utf-8", "replace").splitlines()
            if line.startswith(("fatal:", "error:", "warning:")) or "non-local" in line
        ]
        text = "%-26s %-10s %-22s rc %3d  %s" % (what, spelling, entry[0], done.returncode, " | ".join(said[:4]))
        if look:
            text += " || there: " + there(look)
        if listed:
            lines = done.stdout.decode("utf-8", "replace").splitlines()
            text += " || " + ", ".join(line for line in lines if line.startswith(("worktree ", "prunable")))
        top = slashes(self.top)
        for name in (top, self.top, top[3:] if WINDOWS else top, self.top[3:] if WINDOWS else top):
            text = text.replace(name, "<top>")
        print(text, flush=True)
        if spelling == "local" and done.returncode:
            self.refused_here.append("%s, %s" % (what, entry[0]))
        return done.returncode == 0

    def case(self, prefix):
        """A new folder for one block of rows: (its name on this disk, its name in this spelling)."""
        self.cases += 1
        here = slashes(os.path.join(self.top, str(self.cases)))
        os.mkdir(here)
        return here, prefix + here[DISK:]

    def repository(self, folder):
        self.must(None, "init", "-q", folder)
        os.mkdir(os.path.join(folder, "below"))
        for name in ("a.txt", "below/b.txt"):
            with open(os.path.join(folder, name), "w") as file:
                file.write(name + "\n")
        self.must(folder, "add", ".")
        self.must(folder, "commit", "-q", "-m", "one")


def entries(place, *names):
    """Without an entry, with one for each of these folders, with `*`."""
    return [("no entry", []), ("entry " + "+".join(names), [place + "/" + name for name in names]), ("*", ["*"])]


def init(rows, spelling, prefix):
    for kind, args, look in (("", [], ["status", "--short"]), (" --bare", ["--bare"], ["rev-parse", "--git-dir"])):
        for number in range(3):
            here, place = rows.case(prefix or rows.top[:DISK])
            entry = entries(place, "made")[number]
            for what in ("init" + kind, "init" + kind + ", again"):
                rows.ask(what, spelling, entry, None, ["init", "-q"] + args + [place + "/made"], here + "/made")
            rows.ask(look[0] + " after init" + kind, spelling, entry, place + "/made", look)


def clone(rows, spelling, prefix):
    always = ["-c", "protocol.file.allow=always"]
    kinds = (
        ("clone", ["clone", "-q"], "plain"),
        ("clone --no-local", ["clone", "-q", "--no-local"], "plain"),
        ("clone --recurse-submodules", always + ["clone", "-q", "--recurse-submodules"], "super"),
    )
    for what, args, source in kinds:
        for number in range(4 if source == "super" else 3):
            here, place = rows.case(prefix or rows.top[:DISK])
            asked = entries(place, "new") + entries(place, "new", "new/sub")[1:2]
            rows.ask(what, spelling, asked[number], None, args + [slashes(rows.top) + "/" + source, place + "/new"], here + "/new")
            if os.path.isdir(here + "/new"):
                rows.ask("status after it", spelling, asked[number], place + "/new", ["status", "--short"])
            if source == "super" and os.path.isdir(here + "/new/sub"):
                print("%-26s %-10s %-22s         there: %s" % ("  its submodule", spelling, asked[number][0], there(here + "/new/sub")))


def worktree(rows, spelling, prefix):
    """The repository is on this disk, its worktree is made there."""

    def fixture(at=None):
        here, place = rows.case(prefix or rows.top[:DISK])
        rows.repository(here + "/user")
        if at:
            rows.must(here + "/user", "worktree", "add", "-q", "-b", "side", (place if at == "tree" else here) + "/" + at)
        return here, place, here + "/user"

    for number in range(3):
        here, place, user = fixture()
        entry = entries(place, "tree")[number]
        rows.ask("worktree add", spelling, entry, user, ["worktree", "add", "-q", "-b", "side", place + "/tree"], here + "/tree")
        if os.path.isdir(here + "/tree"):
            rows.ask("status in it", spelling, entry, place + "/tree", ["status", "--short"])
        rows.ask("worktree list", spelling, entry, user, ["worktree", "list", "--porcelain"], listed=True)

        for what, first, goal, names in (
            ("worktree move, there", "tree", place + "/moved", ("tree", "moved")),
            ("worktree move, to here", "tree", None, ("tree",)),
            ("worktree move, from here", "local", place + "/moved", ("moved",)),
        ):
            here, place, user = fixture(first)
            goal = here + "/moved" if goal is None else place + "/moved"
            old = (place if first == "tree" else here) + "/" + first
            entry = entries(place, *names)[number]
            rows.ask(what, spelling, entry, user, ["worktree", "move", old, goal], here + "/moved")
            print("%-26s %-10s %-22s         there: %s" % ("  the old folder", spelling, entry[0], there(here + "/" + first)))
            rows.ask("worktree list", spelling, entry, user, ["worktree", "list", "--porcelain"], listed=True)

        here, place, user = fixture("tree")
        entry = entries(place, "tree")[number]
        rows.ask("worktree remove", spelling, entry, user, ["worktree", "remove", place + "/tree"], here + "/tree")
        rows.ask("worktree list", spelling, entry, user, ["worktree", "list", "--porcelain"], listed=True)

        # a changed file: Git has to look inside before it says no
        here, place, user = fixture("tree")
        entry = entries(place, "tree")[number]
        with open(here + "/tree/a.txt", "a") as file:
            file.write("changed\n")
        rows.ask("worktree remove, changed", spelling, entry, user, ["worktree", "remove", place + "/tree"], here + "/tree")


def worktree_here(rows, spelling, prefix):
    """The repository is there, its worktree is made on this disk."""
    for number in range(4):
        here, place = rows.case(prefix or rows.top[:DISK])
        rows.repository(here + "/user")
        repository, tree = place + "/user", here + "/tree"
        entry = [("no entry", []), ("entry user", [repository]), ("entry tree", [tree]), ("*", ["*"])][number]
        rows.ask("its worktree here", spelling, entry, repository, ["worktree", "add", "-q", "-b", "side", tree], tree)
        if not os.path.isdir(tree):
            rows.must(repository, "worktree", "add", "-q", "-b", "side2", tree)
        rows.ask("status in it", spelling, entry, tree, ["status", "--short"])


def link(rows, spelling, prefix):
    """A symbolic link on this disk to a repository there."""
    for number in range(4):
        here, place = rows.case(prefix or rows.top[:DISK])
        rows.repository(here + "/user")
        name, goal = here + "/link", place + "/user"
        os.symlink(goal.replace("/", "\\") if WINDOWS else goal, name, target_is_directory=True)
        entry = [("no entry", []), ("entry link", [name]), ("entry user", [goal]), ("*", ["*"])][number]
        rows.ask("status by a link", spelling, entry, name, ["status", "--short"])
        rows.ask("status below the link", spelling, entry, name + "/below", ["status", "--short"])


def spellings():
    found = [("local", "")]
    if WINDOWS:
        found.append(("//host", "//localhost/C$"))
    # (elsewhere a "letter" is a folder that is a link to /: such as connected=/tmp/x/s)
    return found + [(name, letter) for name, letter in LETTERS]


def main():
    with tempfile.TemporaryDirectory(prefix="git-makes-", ignore_cleanup_errors=True) as top:
        top = os.path.realpath(top)
        rows = Rows(top)
        print(rows.must(None, "--version"), "| disk", top[:2] if WINDOWS else "/", "| letters", LETTERS or "none")
        if WINDOWS and top[0].upper() != "C":
            raise SystemExit("the temporary folder has to be on C:")
        rows.repository(slashes(top) + "/plain")
        rows.repository(slashes(top) + "/super")
        rows.must(top + "/super", "-c", "protocol.file.allow=always", "submodule", "--quiet", "add", slashes(top) + "/plain", "sub")
        rows.must(top + "/super", "commit", "-q", "-m", "sub")
        asked = []
        for spelling, prefix in spellings():
            if prefix and not os.path.isdir(prefix + slashes(top)[DISK:]):
                print("not reachable here, so not asked:", spelling)
                continue
            asked.append(spelling)
            for block in (init, clone, worktree, worktree_here, link):
                try:
                    block(rows, spelling, prefix)
                except (OSError, RuntimeError, subprocess.TimeoutExpired) as error:
                    rows.failed.append("%s, %s" % (block.__name__, spelling))
                    print("BROKEN OFF | %s, %s: %s" % (block.__name__, spelling, error), flush=True)
        print("RESULT | %d rows, spellings: %s" % (rows.count, ", ".join(asked)))
        wrong = [] if OTHER_OWNER else [row for row in rows.refused_here if not row.startswith("worktree remove, changed")]
        if rows.failed or wrong:
            raise SystemExit("broken off: %s; refused on this disk: %s" % (rows.failed or "none", wrong or "none"))


main()
