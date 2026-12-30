"""Creates the `changes` bench fixture: a checkout with several changed files, for the select-file scenario.

    python -I tools/gpui/new_changes_fixture.py <parent-folder>     (e.g. artifacts/fixtures/changes)

<parent>/repo: ~3,000 code-like files (C#, TypeScript, JSON, Markdown) in nested folders, 500 commits by fictional
authors, a tip commit that changes 12 files, and a working tree with 12 unstaged modifications (30-200 changed lines
each), 2 staged files and 1 untracked file. Deterministic (fixed seed), about 20 MB. Refuses to overwrite a folder
that is not an earlier fixture (marker file `.sgd-changes-fixture`).
"""

import os
import random
import shutil
import subprocess
import sys
import time

SEED = 0x5347440001
FOLDERS = 30
FILES_PER_FOLDER = 100
COMMITS = 500
AUTHORS = [("Alex Morgan", "alex@example.com"), ("Mira Okafor", "mira@example.com"), ("Sam Lee", "sam@example.com")]
WORDS = ["zone", "valve", "moisture", "forecast", "schedule", "sensor", "reading", "target", "minutes", "queue",
         "evening", "retry", "backoff", "limit", "season", "orchard", "tree", "water", "plan", "report"]


def ident(rng):
    return rng.choice(WORDS) + rng.choice(WORDS).capitalize()


def cs_line(rng, indent):
    kind = rng.randrange(8)
    pad = "    " * indent
    if kind == 0:
        return f"{pad}// {rng.choice(WORDS)} {rng.choice(WORDS)} {rng.choice(WORDS)}"
    if kind == 1:
        return f'{pad}var {ident(rng)} = "{rng.choice(WORDS)}-{rng.randrange(1000)}";'
    if kind == 2:
        return f"{pad}if ({ident(rng)} > {rng.randrange(100)}) return {ident(rng)}.{ident(rng).capitalize()}();"
    if kind == 3:
        return f"{pad}{ident(rng)}.{ident(rng).capitalize()}({ident(rng)}, {rng.randrange(60)});"
    if kind == 4:
        return f"{pad}var {ident(rng)} = Math.Min({ident(rng)}, {rng.random():.2f});"
    if kind == 5:
        return f"{pad}log.Info($\"{{{ident(rng)}}}: {{{ident(rng)}:0}} min\");"
    if kind == 6:
        return f"{pad}foreach (var item in {ident(rng)}) total += item.{ident(rng).capitalize()};"
    return f"{pad}return new({ident(rng)}.Id, Minutes({ident(rng)}));"


def cs_file(rng, name, lines):
    out = ["namespace Orchard.Service;", "", f"public sealed class {name}", "{"]
    while len(out) < lines - 2:
        method = ident(rng).capitalize()
        out += [f"    public int {method}(Zone zone, Forecast forecast)", "    {"]
        out += [cs_line(rng, 2) for _ in range(rng.randrange(4, 14))]
        out += ["    }", ""]
    out += ["}", ""]
    return "\n".join(out)


def ts_file(rng, name, lines):
    out = [f"import {{ {ident(rng)} }} from './{rng.choice(WORDS)}';", "", f"export class {name} {{"]
    while len(out) < lines - 1:
        out.append(f"  {ident(rng)}({ident(rng)}: number): string {{ return `${{{ident(rng)}}}-{rng.randrange(99)}`; }}")
    out += ["}", ""]
    return "\n".join(out)


def json_file(rng, lines):
    items = [f'  "{ident(rng)}": {rng.randrange(10000)}' for _ in range(max(3, lines - 2))]
    return "{\n" + ",\n".join(items) + "\n}\n"


def md_file(rng, name, lines):
    out = [f"# {name}", ""]
    while len(out) < lines:
        out.append(" ".join(rng.choice(WORDS) for _ in range(rng.randrange(6, 16))).capitalize() + ".")
    return "\n".join(out) + "\n"


def make_file(rng, path):
    base = os.path.splitext(os.path.basename(path))[0]
    lines = rng.randrange(40, 260)
    if path.endswith(".cs"):
        return cs_file(rng, base, lines)
    if path.endswith(".ts"):
        return ts_file(rng, base, lines)
    if path.endswith(".json"):
        return json_file(rng, lines)
    return md_file(rng, base, lines)


def edit(rng, text, changed):
    """Replaces, inserts and deletes about `changed` lines in a few hunks."""
    lines = text.split("\n")
    for _ in range(max(1, changed // 10)):
        at = rng.randrange(1, max(2, len(lines) - 12))
        n = rng.randrange(2, 12)
        mode = rng.randrange(3)
        if mode == 0:
            lines[at:at + n] = [cs_line(rng, 2) for _ in range(n)]
        elif mode == 1:
            lines[at:at] = [cs_line(rng, 2) for _ in range(n)]
        else:
            del lines[at:at + max(1, n // 2)]
    return "\n".join(lines)


def data(payload):
    raw = payload.encode("utf-8")
    return b"data %d\n" % len(raw) + raw + b"\n"


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    parent = os.path.abspath(sys.argv[1])
    marker = os.path.join(parent, ".sgd-changes-fixture")
    if os.path.exists(parent):
        if not os.path.exists(marker):
            sys.exit(f"{parent} exists and is not a changes fixture")

        def writable(func, path, _):  # Git's pack files are read-only on Windows
            os.chmod(path, 0o666)
            func(path)

        shutil.rmtree(parent, onexc=writable)
    repo = os.path.join(parent, "repo")
    os.makedirs(repo)
    open(marker, "w").close()
    config = os.path.join(parent, "gitconfig")
    with open(config, "w") as f:
        f.write("[user]\n\tname = Alex Morgan\n\temail = alex@example.com\n[core]\n\tautocrlf = false\n")
    env = dict(os.environ, GIT_CONFIG_GLOBAL=config, GIT_CONFIG_NOSYSTEM="1")

    def git(*args, stdin=None):
        subprocess.run(["git", "-C", repo, *args], input=stdin, env=env, check=True, stdout=subprocess.DEVNULL)

    git("init", "-q", "-b", "main")
    # Both apps read it with the machine's Git configuration: pin line endings in the repository's own config.
    git("config", "core.autocrlf", "false")
    rng = random.Random(SEED)
    exts = [".cs"] * 6 + [".ts"] * 2 + [".json", ".md"]
    paths = [f"src/{WORDS[d % len(WORDS)]}-{d:02d}/{ident(rng).capitalize()}{i:03d}{rng.choice(exts)}"
             for d in range(FOLDERS) for i in range(FILES_PER_FOLDER)]
    files = {p: make_file(rng, p) for p in paths}

    stream = bytearray()
    when = 1_700_000_000
    for number in range(COMMITS):
        name, email = AUTHORS[number % len(AUTHORS)]
        when += rng.randrange(600, 7200)
        if number == 0:
            touched, subject = paths, "Initial import"
        elif number == COMMITS - 1:
            touched, subject = rng.sample(paths, 12), "Raise the moisture target on hot days"
        else:
            touched = rng.sample(paths, rng.randrange(1, 6))
            subject = f"{rng.choice(WORDS).capitalize()} the {rng.choice(WORDS)} {rng.choice(WORDS)}"
        if number:
            for p in touched:
                files[p] = edit(rng, files[p], 20 if number == COMMITS - 1 else rng.randrange(4, 30))
        stream += b"commit refs/heads/main\n"
        stream += f"author {name} <{email}> {when} +0000\ncommitter {name} <{email}> {when} +0000\n".encode()
        stream += data(subject)  # without `from`, fast-import continues the branch from its previous commit
        for p in touched:
            stream += f"M 100644 inline {p}\n".encode() + data(files[p])
        stream += b"\n"
    git("fast-import", "--quiet", stdin=bytes(stream))
    git("reset", "-q", "--hard", "main")

    def write(path, text):
        full = os.path.join(repo, path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)

    edited = rng.sample(paths, 15)
    for p in edited[:12]:
        write(p, edit(rng, files[p], rng.randrange(30, 200)))
    # A status reads every file that was written in the second of the index: no `git add` in the second of the 3,000 files, or
    # how long the apps take to start would depend on the moment this script ran.
    newest = max(os.stat(os.path.join(repo, p)).st_mtime for p in paths)
    while int(time.time()) <= int(newest):
        time.sleep(0.05)
    for p in edited[12:14]:
        write(p, edit(rng, files[p], 20))
        git("add", "--", p)
    write("src/new/HeatWaveRule.cs", cs_file(rng, "HeatWaveRule", 120))
    print(repo)


if __name__ == "__main__":
    main()
