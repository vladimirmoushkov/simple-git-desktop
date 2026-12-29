#!/usr/bin/env python3
"""Whole writes over random small repositories, by the engine and by Git, in two copies of the same checkout.

Compared are HEAD's commit, the index with its flags, every file and folder with its mode, the state files, the stash list
and the reflogs. Areas:

  near       a file and a folder of one name, in the commits, the index and the working folder; every local write
  dirty      merge, cherry-pick and stash apply over a checkout with changes of every kind
  untracked  stash apply of stashes with untracked and ignored files
  limits     renames around merge.renameLimit and diff.renameLimit
  drivers    merge drivers and merge attributes
  case       core.ignorecase
  sparse     sparse checkouts
  stage      stash apply --index over staged changes, with the apply.* and core.whitespace settings

usage: compare_random.py <one_write> <scratch folder> <area> <count> <seed> [--only operation] [--show n] [--keep]
`one_write` is the example of sgd_core of that name; git is taken from PATH. A seed that found something once is in FIXED
and always runs first. DIFFERENT and "REFUSED AND CHANGED" are findings; the exit code is 1 then. The other lines are
counts to be read: a refusal by name is allowed, and where both stop, Git may leave more behind than the engine.
known.txt has the scenes that differ for a reason. Such a scene is a finding only when it differs in another way than the
list says, or no longer.
"""
import argparse, collections, concurrent.futures, os, random, re, shutil, stat, subprocess, sys
import by_git

FIXED = {"near": [1473, 2659], "dirty": [30110, 30151, 30329, 30799, 30914, 30963],
         "untracked": [20178, 20220, 20238, 20763, 30015], "case": [20069, 20290, 50057], "drivers": [20422, 20534, 20866],
         "sparse": [34, 72, 892, 2431]}
FILE, RUN, LINK, MODULE = "100644", "100755", "120000", "160000"
WRITE_DATE = 1800000000
ENV = {}
CLOCK = [1700000000]


def git(folder, *args, stdin=None, ok=True):
    env = dict(ENV, GIT_AUTHOR_DATE=f"{CLOCK[0]} +0000", GIT_COMMITTER_DATE=f"{CLOCK[0]} +0000")
    done = subprocess.run(["git", "-C", folder, *args], input=stdin, env=env, capture_output=True)
    if ok and done.returncode:
        raise SystemExit(f"git {args} in {folder}: {done.stderr.decode(errors='replace')}")
    return done


def out(folder, *args):
    return git(folder, *args, ok=False).stdout.decode(errors="replace")


class Repository:
    """Commits are made from dictionaries of path to (mode, content), without a working folder."""
    made = 0

    def __init__(self, top, settings):
        Repository.made += 1
        self.at = f"{top}/r{Repository.made}"
        subprocess.run(["git", "init", "-q", self.at], env=ENV, check=True)
        for name, value in settings.items():
            git(self.at, "config", name, value)

    def tree(self, files):
        level, below = {}, {}
        for path, (mode, content) in files.items():
            if "/" in path:
                first, rest = path.split("/", 1)
                below.setdefault(first, {})[rest] = (mode, content)
                continue
            if mode != MODULE:
                content = git(self.at, "hash-object", "-w", "--stdin", stdin=content.encode()).stdout.decode().strip()
            level[path] = (mode, content)
        for name, files in below.items():
            level[name] = ("40000", self.tree(files))
        text = b""
        for name, (mode, i) in sorted(level.items(), key=lambda x: (x[0] + "/" * (x[1][0] == "40000")).encode()):
            text += mode.encode() + b" " + name.encode() + b"\0" + bytes.fromhex(i)
        made = git(self.at, "hash-object", "-w", "-t", "tree", "--literally", "--stdin", stdin=text)
        return made.stdout.decode().strip()

    def commit(self, files, *parents):
        CLOCK[0] += 60
        named = [word for parent in parents for word in ("-p", parent)]
        return git(self.at, "commit-tree", self.tree(files), *named, "-m", "x").stdout.decode().strip()


def put(files, path, value):
    files = {p: v for p, v in files.items() if not (p.startswith(path + "/") or path.startswith(p + "/"))}
    files[path] = value
    return files


def above(path):
    parts = path.split("/")
    return ["/".join(parts[:k]) for k in range(1, len(parts))]


def write(d, path, content, mode=0o644, link=None):
    """Whatever is in the way goes."""
    at = f"{d}/{path}"
    for folder in above(path):
        folder = f"{d}/{folder}"
        if os.path.islink(folder) or os.path.isfile(folder):
            os.remove(folder)
    if os.path.isdir(at) and not os.path.islink(at):
        shutil.rmtree(at)
    elif os.path.lexists(at):
        os.remove(at)
    os.makedirs(os.path.dirname(at), exist_ok=True)
    if link:
        os.symlink(link, at)
    else:
        with open(at, "w") as file:
            file.write(content)
        os.chmod(at, mode)


def append(at, text):
    with open(at, "a") as file:
        file.write(text)


def plain(at):
    return os.path.isfile(at) and not os.path.islink(at)


def tracked(d):
    return [path for path in out(d, "ls-files").split("\n") if path]


# ------------------------------------------------------------------------------------------------ what is compared

def state(d):
    found = {" ".join(args): out(d, *args) for args in (
        ["rev-parse", "HEAD^{tree}"], ["ls-files", "-s"], ["ls-files", "-v"], ["status", "--porcelain", "-uall"],
        ["log", "-1", "--format=%H %P"], ["stash", "list"])}
    files, folders = [], []
    for top, names, plain_names in os.walk(d):
        if top == d:
            names.remove(".git")
        folders.append(top[len(d):])
        for name in plain_names + [name for name in names if os.path.islink(f"{top}/{name}")]:
            at = f"{top}/{name}"
            mode = os.lstat(at).st_mode
            files.append((at[len(d):], oct(mode), os.readlink(at) if stat.S_ISLNK(mode) else open(at, "rb").read()))
    found["files"], found["folders"] = repr(sorted(files)), repr(sorted(folders))
    for name in ("MERGE_HEAD", "MERGE_MODE", "MERGE_MSG", "CHERRY_PICK_HEAD", "AUTO_MERGE", "ORIG_HEAD", "logs/HEAD",
                 "logs/refs/heads/main", "logs/refs/stash"):
        at = f"{d}/.git/{name}"
        found[name] = re.sub(r"> \d+ [+-]\d+", "> T", open(at).read()) if os.path.exists(at) else "-"
    return found


# Git leaves these also where it stops; a difference in them alone is counted apart
BESIDE = ("AUTO_MERGE", "ORIG_HEAD", "logs/HEAD", "logs/refs/heads/main", "logs/refs/stash")


def core(found):
    return {name: value for name, value in found.items() if name not in BESIDE}


# ------------------------------------------------------------------------------------------- near: files and folders

NEAR_OPS = ["stage-all", "stage-one", "stage-last", "unstage-all", "unstage-one", "unstage-last", "undo", "squash",
            "stash-push", "stash-push-untracked", "stash-apply", "stash-pop", "switch", "merge", "pick", "pick-abort",
            "merge-abort"]
NEAR_PATHS = ["f", "f/a", "f/b", "f/c/d", "g", "g/a", "h", "h/x", "F", "F/a"]
FIVE = "a\nb\nc\nd\ne\n"


def near_value(r):
    return r.choice([FILE] * 5 + [RUN]), r.choice([FIVE, FIVE, "x\n", "y\n", "a\nb\nc\nd\nE\n", "A\nb\nc\nd\ne\n", ""])


def near_tree(r, base, count):
    files = dict(base)
    for _ in range(count):
        own = [path for path in files if path != "k"]
        if r.random() < .65 or not own:
            files = put(files, r.choice(NEAR_PATHS[:8]), near_value(r))
        else:
            files.pop(r.choice(own))
    return files


def near_dirt(r, d):
    kinds = ["write", "write", "write", "del", "deldir", "link", "add", "addall", "rmc", "edit", "exclude", "same", "chmod"]
    acts = [(r.choice(kinds), r.choice(NEAR_PATHS), r.choice(["mine\n", "x\n", FIVE, ""]), r.random())
            for _ in range(r.randint(1, 4))]
    for kind, path, content, z in acts:
        known = tracked(d)
        one = known[int(z * len(known))] if known else None
        at = f"{d}/{one}"
        top = f"{d}/{one.split('/')[0]}" if one else None
        if kind == "write":
            write(d, path, content)
        elif kind == "same" and one:
            write(d, path, out(d, "show", ":" + one))
        elif kind == "del" and one and os.path.lexists(at) and not os.path.isdir(at):
            os.remove(at)
        elif kind == "deldir" and one and "/" in one and os.path.isdir(top) and not os.path.islink(top):
            shutil.rmtree(top)
        elif kind == "link":
            write(d, path, "", link="k")
        elif kind == "add" and os.path.lexists(f"{d}/{path}"):
            git(d, "add", "-A", "--", path, ok=False)
        elif kind == "addall":
            git(d, "add", "-A", ok=False)
        elif kind == "rmc" and one:
            git(d, "rm", "-q", "--cached", one, ok=False)
        elif kind == "edit" and one and plain(at):
            append(at, "more\n")
        elif kind == "chmod" and one and plain(at):
            os.chmod(at, 0o755)
        elif kind == "exclude":
            append(f"{d}/.git/info/exclude", f"/{path}\n")


def near(top, seed, only):
    r = random.Random(f"near{seed}")
    op = only or r.choice(NEAR_OPS)
    settings = {"user.name": "a", "user.email": "a@example.invalid"}
    if r.random() < .2:
        settings["core.ignorecase"] = "true"
    root = near_tree(r, {"k": (FILE, "k\n")}, r.randint(2, 5))
    ours, theirs = near_tree(r, root, r.randint(1, 3)), near_tree(r, root, r.randint(1, 3))
    repo = Repository(top, settings)
    d, base = repo.at, repo.commit(root)
    main = repo.commit(ours, base)
    side = repo.commit(theirs, main if op in ("switch", "merge") and r.random() < .4 else base)
    begin(d, main, side)
    if op in ("stash-apply", "stash-pop"):
        git(d, "reset", "-q", "--hard", base, ok=False)
        near_dirt(r, d)
        git(d, "stash", "push", "-q", *(["-u"] if r.random() < .7 else []), ok=False)
        git(d, "reset", "-q", "--hard", main, ok=False)
        git(d, "clean", "-qfdx", ok=False)
        if not out(d, "stash", "list"):
            return None
        if r.random() < .6:
            near_dirt(r, d)
    elif op in ("pick-abort", "merge-abort"):
        git(d, *(["cherry-pick", "side"] if op == "pick-abort" else ["merge", "--no-edit", "side"]), ok=False)
        if not os.path.exists(f"{d}/.git/" + ("CHERRY_PICK_HEAD" if op == "pick-abort" else "MERGE_HEAD")):
            return None
        if r.random() < .8:
            near_dirt(r, d)
    else:
        near_dirt(r, d)
    return f"{op} {seed}", op, d, []


# -------------------------------------------------------------------------------- the other areas: merge, pick, stash

NAMES = ["f", "f-", "f/a", "f/b", "f/c/d", "g", "g-x", "g/a", "h"]


def value(r):
    k = r.random()
    lines = [f"l{i}\n" for i in range(9)]
    for _ in range(r.randint(0, 2)):
        lines[r.randint(0, 8)] = r.choice("xyz") + "\n"
    if k < .6:
        return r.choice([FILE] * 5 + [RUN]), "".join(lines)
    if k < .75:
        return r.choice([FILE, RUN]), r.choice(["", "a\n", "a\nb\n", "a\0b\n"])
    if k < .9:
        return MODULE, r.choice("123") * 40
    return LINK, r.choice(["a", "b"])


def change(files, r):
    for _ in range(r.randint(1, 3)):
        k = r.random()
        own = [path for path in files if path != "k"]
        if k < .45 or not own:
            files = put(files, r.choice(NAMES), value(r))
        elif k < .6:
            files = {path: v for path, v in files.items() if path != r.choice(own)}
        elif k < .75:
            path = r.choice(own)
            moved = files[path]
            files = {p: v for p, v in files.items() if p != path}
            files = put(files, r.choice(NAMES), moved)
        else:
            path = r.choice(own)
            mode, content = files[path]
            if mode in (FILE, RUN):
                if r.random() < .3:
                    mode = RUN if mode != RUN else FILE
                else:
                    content = content.replace(r.choice(["l1\n", "l7\n", "l4\n"]), r.choice("uvw") + "\n")
                files = put(files, path, (mode, content))
    return files


def dirt(r):
    """The same random changes in any copy of the checkout."""
    kinds = ["edit", "edit", "new", "new", "del", "chmod", "stage", "unstage", "ignored", "emptydir", "touch", "link", "same",
             "flag"]
    acts = [(r.choice(kinds), r.choice(NAMES), r.choice(NAMES + ["n/new", "zz"]), r.random())
            for _ in range(r.randint(1, 3))]

    def do(d):
        for kind, first, path, z in acts:
            known = tracked(d)
            one = first if first in known else known[int(z * len(known))] if known else None
            at = f"{d}/{one or 'x'}"
            is_file = one and plain(at)
            if kind == "edit" and is_file:
                append(at, "dirty\n")
            elif kind == "new":
                write(d, path, "new\n")
            elif kind == "ignored":
                append(f"{d}/.git/info/exclude", f"/{path}\n")
                write(d, path, "ign\n")
            elif kind == "del" and is_file:
                os.remove(at)
            elif kind == "chmod" and is_file:
                os.chmod(at, os.stat(at).st_mode ^ 0o111)
            elif kind == "stage" and is_file:
                append(at, "staged\n")
                git(d, "add", one, ok=False)
            elif kind == "unstage" and one:
                git(d, "rm", "-q", "--cached", one, ok=False)
            elif kind == "emptydir" and not os.path.lexists(f"{d}/{path}"):
                if not any(os.path.isfile(f"{d}/{up}") or os.path.islink(f"{d}/{up}") for up in above(path)):
                    os.makedirs(f"{d}/{path}", exist_ok=True)
            elif kind == "touch" and is_file:
                os.utime(at, (1, 1))
            elif kind == "link" and is_file:
                os.remove(at)
                os.symlink("k", at)
            elif kind == "same":  # what the other side has, untracked or as an edit
                theirs = git(d, "show", "side:" + path, ok=False)
                if theirs.returncode == 0 and out(d, "cat-file", "-t", "side:" + path) == "blob\n":
                    write(d, path, theirs.stdout.decode())
            elif kind == "flag" and one:
                git(d, "update-index", "--assume-unchanged" if z < .5 else "--skip-worktree", one, ok=False)
    return do


def limits(r):
    def big(i):
        return "".join(f"{i} {j} {r.randint(0, 9)}\n" for j in range(12))

    def edited(text, z):
        if z < .15:
            return text
        if z < .4:
            return text.replace(" 0\n", " z\n", 1)
        return text.replace(" 1\n", " z\n").replace(" 2\n", " y\n").replace(" 3\n", " x\n").replace(" 4\n", " w\n")

    def renamed(files, half):
        files = dict(files)
        for path in list(files):
            z = r.random()
            if path != "k" and r.random() < .85 and int(path[-1]) % 2 != half:
                continue
            if path != "k" and z < .55:
                mode, text = files.pop(path)
                text = edited(text, z)
                files[r.choice(["a", "b", "n"]) + "/" + r.choice("pqrst") + path[-1]] = (mode, text)
            elif path != "k" and z < .7:
                files[path] = (files[path][0], files[path][1].replace(" 5\n", " v\n", 1) + "end\n")
        return files

    count, root = r.randint(2, 7), {"k": (FILE, "k\n")}
    for j in range(count):
        content = (FILE, big(j))
        root[r.choice(["a", "b"]) + f"/f{j}"] = content
    ours, theirs = renamed(root, 0), renamed(root, 1)
    limit = str(r.choice([0, 1, 1, 2, 2, 3, 4, 5, -1]))
    settings = {r.choice(["merge.renameLimit", "diff.renameLimit"]): limit}
    if r.random() < .2:
        settings["merge.renameLimit"] = str(r.randint(1, 4))
    return root, ours, theirs, settings


def staged_lines(r):
    few = lambda: "".join(r.choice(["a\n"] * 4 + ["b\n", "c\n", "  a\n", "a \n", "\n", "a b\n", "a  b\n"])
                          for _ in range(r.choice([1, 2, 4, 8, 12, 16])))
    root = {"k": (FILE, "k\n"), **{path: (r.choice([FILE, FILE, RUN]), few()) for path in ("f", "g", "h")}}

    def edited(held):
        mode, text = held
        lines = text.splitlines(True)
        for _ in range(r.choice([0, 1, 1, 2])):
            j, z = r.randint(0, len(lines)), r.random()
            if z < .6:
                lines.insert(j, r.choice(["a\n"] * 3 + ["b\n", "a \n", "\n", "a b\n"]))
            elif lines:
                lines.pop(min(j, len(lines) - 1))
        text = "".join(lines)
        if r.random() < .1:
            text = text.rstrip("\n")
        return (RUN if mode != RUN else FILE) if r.random() < .3 else mode, text

    theirs = {path: edited(v) if path != "k" and r.random() < .7 else v for path, v in root.items()}
    ours = {}
    for path, v in root.items():
        z, other = r.random(), theirs[path]
        ours[path] = (other if z < .45 else (other[0], v[1]) if z < .55 else (v[0], other[1]) if z < .65
                      else edited(v) if z < .75 else v)
    settings = {}
    if r.random() < .35:
        settings["apply.whitespace"] = r.choice(["fix", "strip", "error", "error-all", "warn", "nowarn"])
    if r.random() < .25:
        settings["apply.ignorewhitespace"] = r.choice(["change", "no", "never"])
    if r.random() < .15:
        settings["core.whitespace"] = r.choice(["tab-in-indent", "-blank-at-eol", "cr-at-eol", "-blank-at-eof"])
    return root, ours, theirs, settings


def drivers(r, root, ours, theirs):
    settings = {"merge.default": r.choice(["union", "text", "binary", "my", "none"])} if r.random() < .4 else {}
    for name in ("my", "union", "text"):
        if r.random() < (.8 if name == "my" else .12):
            settings[f"merge.{name}.driver"] = r.choice(["cp %B %A", "true", "false", "cat %B >> %A", "exit 130"])
            if r.random() < .3:
                settings[f"merge.{name}.recursive"] = r.choice(["binary", "text"])
    rule = r.choice(["* merge=my\n", "f merge=my\n", "g merge=my\n", "* merge\n", "* -merge\n", "* merge=nope\n",
                     "f merge=text\n", "* !merge\n", "*.x merge=my\n", "f/a merge=my\nf merge=binary\n",
                     "[attr]m merge=my\ng m\n"])
    where = r.choice(["root", "info", "ours", "theirs", "file"])
    for name, files in (("root", root), ("ours", ours), ("theirs", theirs)):
        if where in ("root", name):
            files[".gitattributes"] = (FILE, rule)
    return settings, where, rule


def other_case(r, root, ours, theirs):
    def capitals(files):
        found = {}
        for path, v in files.items():
            if path != "k" and r.random() < .3:
                path = path.upper()
            elif path != "k" and r.random() < .2:
                path = path.capitalize()
            found[path] = v
        kept = {}
        for path, v in found.items():
            if not any(p != path and (p.startswith(path + "/") or path.startswith(p + "/")) for p in kept):
                kept[path] = v
        return kept
    z = r.random()
    if z < .5:
        theirs = capitals(theirs)
    elif z < .8:
        ours = capitals(ours)
    else:
        root = capitals(root)
    return root, ours, theirs


def stashed(r, area, base, side, main):
    extra = []
    if area == "untracked":
        extra = [(r.choice(NAMES + ["n/u", "u"]), r.choice(["u\n", "", "x y\n"])) for _ in range(r.randint(1, 3))]
    staged = area == "stage" or r.random() < .6
    present, everything = r.random() < .3, r.random() < .25

    def do(d):
        git(d, "reset", "-q", "--hard", base, ok=False)
        git(d, "read-tree", "-u", "--reset", side, ok=False)
        if not staged:
            git(d, "reset", "-q", ok=False)
        have = tracked(d)
        new = [(path, text) for path, text in extra
               if not any(path == p or p.startswith(path + "/") or path.startswith(p + "/") for p in have)]
        for path, text in new:
            write(d, path, text)
        what = ["--all"] if everything else ["-u"] if new or not staged else []
        git(d, "stash", "push", "-q", *what, ok=False)
        git(d, "reset", "-q", "--hard", main, ok=False)
        for path, text in new[:1] if present else []:
            if not os.path.lexists(f"{d}/{path}") and not any(os.path.isfile(f"{d}/{up}") for up in above(path)):
                write(d, path, text)
    return do


def sparse(r):
    cone, folders = r.random() < .6, r.sample(["f", "g", "h", "n"], r.randint(1, 2))
    off, back = r.random() < .25, r.random() < .3

    def do(d):
        git(d, "sparse-checkout", "set", *(["--cone"] if cone else ["--no-cone", "/k"]), *folders, ok=False)
        if back:
            write(d, "f/a" if os.path.isdir(f"{d}/f") or not os.path.lexists(f"{d}/f") else "g-x", "back\n")
        for name in ("core.sparseCheckout", "core.sparseCheckoutCone") if off else ():
            git(d, "config", "--worktree", "--unset", name, ok=False)
    return do


def wide(top, area, seed):
    r = random.Random(f"{area}{seed}")
    root = {"k": (FILE, "k\n")}
    for _ in range(r.randint(1, 4)):
        root = put(root, r.choice(NAMES), value(r))
    op, settings, rule, where = r.choice(["merge", "pick", "merge", "stash"]), {}, "", ""
    if area in ("untracked", "stage"):
        op = "stash"
    if area == "limits":
        root, ours, theirs, settings = limits(r)
    else:
        ours, theirs = change(root, r), change(root, r)
    if area == "stage":
        root, ours, theirs, settings = staged_lines(r)
    if area == "drivers":
        settings, where, rule = drivers(r, root, ours, theirs)
    if area == "case":
        settings = {"core.ignorecase": "true"}
        root, ours, theirs = other_case(r, root, ours, theirs)
    if op == "stash":
        no_modules = lambda files: {path: v for path, v in files.items() if v[0] != MODULE}
        root, ours, theirs = no_modules(root), no_modules(ours), no_modules(theirs)
    repo = Repository(top, {"user.name": "a", "user.email": "a@example.invalid", **settings})
    base = repo.commit(root)
    main, side = repo.commit(ours, base), repo.commit(theirs, base)
    steps = []
    if op == "stash":
        steps.append(stashed(r, area, base, side, main))
    if area == "dirty" or area in ("untracked", "case") and r.random() < .3:
        steps.append(dirt(r))
    if where == "info":
        steps.append(lambda d: write(d, ".git/info/attributes", rule))
    if where == "file":
        steps.append(lambda d: os.path.exists(f"{d}/.gitattributes") or write(d, ".gitattributes", rule))
    if area == "sparse":
        steps.append(sparse(r))
    begin(repo.at, main, side)
    return f"{area} {seed} {op} {settings} {where} {rule!r}", "stash-apply" if op == "stash" else op, repo.at, steps


# ---------------------------------------------------------------------------------------------------------- the run

def begin(d, main, side):
    git(d, "update-ref", "refs/heads/main", main)
    git(d, "update-ref", "refs/heads/side", side)
    git(d, "symbolic-ref", "HEAD", "refs/heads/main")
    git(d, "reset", "-q", "--hard", ok=False)


def by_engine(program, work):
    env = dict(ENV, GIT_AUTHOR_DATE=f"{WRITE_DATE} +0000", GIT_COMMITTER_DATE=f"{WRITE_DATE} +0000")
    lines = "".join(f"{op} {folder}\n" for op, folder in work)
    done = subprocess.run([program], input=lines, env=env, capture_output=True, text=True)
    said = done.stdout.split("\n")[:-1]
    if done.returncode or len(said) != len(work):
        raise SystemExit(f"{program} stopped after {len(said)} of {len(work)}: {done.stderr[-800:]}")
    return said


def gits(work):
    _, op, folder, _ = work
    return by_git.does(lambda *args, stdin=None: git(folder, *args, stdin=stdin, ok=False), op, folder)


def judge(before, theirs, ours, answer, said):
    """The name of the result, and whether it is a finding."""
    untouched = core(ours) == core(before)
    if said.startswith("REFUSED"):
        return ("refused by name", False) if untouched else ("REFUSED AND CHANGED", True)
    # (a cherry-pick that stops is no error of the engine's)
    stops = lambda text: not text.startswith("DONE") or text.startswith("DONE stopped")
    if theirs == ours and stops(answer) == stops(said):
        return "both stop" if stops(said) else "same", False
    if stops(answer) and stops(said):
        if untouched:
            return "both stop, ours unchanged, Git's not", False
        return ("both stop, not the same beside", False) if core(theirs) == core(ours) else ("DIFFERENT, both stop", True)
    if stops(answer) != stops(said):
        return f"DIFFERENT, only {'Git' if stops(answer) else 'ours'} stops{' (unchanged)' * untouched}", True
    return ("same, not beside", False) if core(theirs) == core(ours) else ("DIFFERENT, both done", True)


def known(area):
    """known.txt for the area: (seed, operation) to what differs."""
    told = {}
    with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "known.txt")) as lines:
        for line in lines:
            if line.strip() and not line.startswith("#"):
                scene, result, parts, why = (field.strip() for field in line.split("|"))
                name, seed, op = scene.split()
                assert why and (name, int(seed), op) not in told, line
                told[name, int(seed), op] = f"{result} | {parts}"
    return {(seed, op): result for (name, seed, op), result in told.items() if name == area}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("program")
    parser.add_argument("scratch")
    parser.add_argument("area", choices=["near", "dirty", "untracked", "limits", "drivers", "case", "sparse", "stage"])
    parser.add_argument("count", type=int)
    parser.add_argument("seed", type=int)
    parser.add_argument("--only")
    parser.add_argument("--show", type=int, default=6)
    parser.add_argument("--keep", action="store_true")
    given = parser.parse_args()
    top = f"{os.path.abspath(given.scratch)}/compare-random-{os.getpid()}"
    os.makedirs(top)
    open(top + "/empty", "w").close()
    kept = {name: v for name, v in os.environ.items() if not name.startswith("GIT_")}
    ENV.update(kept, HOME=top, GIT_CONFIG_GLOBAL=top + "/empty", GIT_CONFIG_NOSYSTEM="1", LC_ALL="C", GIT_AUTHOR_NAME="a",
               GIT_AUTHOR_EMAIL="a@example.invalid", GIT_COMMITTER_NAME="a", GIT_COMMITTER_EMAIL="a@example.invalid")
    program = os.path.abspath(given.program)
    wanted = range(given.seed, given.seed + given.count)
    seeds = [s for s in FIXED.get(given.area, []) if s not in wanted and not given.only] + list(wanted)
    work = []
    for seed in seeds:
        made = near(top, seed, given.only) if given.area == "near" else wide(top, given.area, seed)
        if made is None:
            continue
        name, op, folder, steps = made
        copies = [f"{top}/w{seed}-{who}" for who in ("git", "ours")]
        for copy in copies:
            shutil.copytree(folder, copy, symlinks=True)
        for copy in copies:
            for step in steps:
                step(copy)
            git(copy, "update-index", "-q", "--refresh", ok=False)
        if op != "stash-apply" or out(copies[1], "stash", "list"):
            work.append((name, op, *copies))
    CLOCK[0] = WRITE_DATE
    before = [state(ours) for *_, ours in work]
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        answers = list(pool.map(gits, work))
    said = by_engine(program, [(op, ours) for _, op, _, ours in work])
    counts, findings, listed = collections.Counter(), 0, known(given.area)
    for (name, op, theirs, ours), was, answer, text in zip(work, before, answers, said):
        left, right = state(theirs), state(ours)
        kind, finding = judge(was, left, right, answer, text)
        scene = int(name.split()[1]), op
        result = f"{kind} | {', '.join(part for part in left if left[part] != right[part]) or '-'}"
        expected = listed.pop(scene, None)
        if finding and result == expected:
            kind, finding = "in known.txt", False
        elif expected:
            print(f"** {given.area} {scene[0]} {op}: known.txt says {expected!r}, now {result!r}")
            kind, finding = "not as known.txt says", True
        counts[op, kind] += 1
        findings += finding
        if finding and findings <= given.show:
            print(f"** {given.area} {scene[0]} {op} | {result}\n   {theirs}\n   git : {answer[:300]}\n   ours: {text[:300]}")
            for part in left:
                if left[part] != right[part]:
                    print(f"     {part}\n       before {was[part][:400]!r}\n       git    {left[part][:400]!r}\n"
                          f"       ours   {right[part][:400]!r}")
    for scene in sorted(listed):
        if scene[0] in seeds and not given.only:
            print(f"** {given.area} {scene[0]} {scene[1]}: in known.txt, and there is no such scene now")
            findings += 1
    for (op, kind), count in sorted(counts.items()):
        print(f"{count:6} {op}: {kind}")
    print(f"{given.area}, seeds {given.seed} to {given.seed + given.count - 1} and {len(seeds) - given.count} fixed: "
          f"{len(work)} compared, {findings} findings")
    if not (given.keep or findings):
        shutil.rmtree(top)
    sys.exit(1 if findings else 0)


main()
