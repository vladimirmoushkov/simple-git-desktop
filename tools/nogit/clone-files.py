#!/usr/bin/env python3
"""What a clone costs with Git, with libgit2's checkout and with the engine's own writer.

    clone-files.py <test program native_clone_costs> <folder for the clones> [--files 1000,20000,100000] [--rounds 5] [--sizes small,mixed]

Each round clones the same local repository (file://) with each of them, in an order that turns from round to round. The
table has the medians: the whole time, the processor time (user and system, which a busy computer changes less), the time of
the working files, and the peak memory of the largest process. The time of the files is what the engine reports; Git's is its
whole time less that of a clone without a checkout. A peak of less than
about 20 MB is this program's own, which its children start with. Linux and macOS only (wait4). The folder must be new, and is removed.
"""
import argparse, os, random, shutil, statistics, subprocess, sys, time

ISOLATED = {"GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "GIT_TERMINAL_PROMPT": "0"}
WORDS = [w.encode() for w in "the engine reads a tree and writes every file once with the bytes that Git has for it".split()]


def body(rng, size):
    out, length = [], 0
    while length < size:
        line = b" ".join(rng.choice(WORDS) for _ in range(rng.randint(3, 12))) + b" %08x" % rng.getrandbits(32)
        out.append(line)
        length += len(line) + 1
    return b"\n".join(out) + b"\n"


def size_of(rng, mixed):
    if not mixed:
        return rng.randint(100, 2000)
    at = rng.random()
    if at < 0.80:
        return rng.randint(500, 8000)
    return rng.randint(8000, 64000) if at < 0.98 else rng.randint(256000, 1000000)


def build(git, bare, files, mixed, converted):
    subprocess.run([git, "init", "-q", "--bare", "--initial-branch=main", bare], check=True, env={**os.environ, **ISOLATED})
    child = subprocess.Popen([git, "-C", bare, "fast-import", "--quiet"], stdin=subprocess.PIPE, env={**os.environ, **ISOLATED})
    rng, put = random.Random(files * 4 + mixed * 2 + converted), child.stdin.write
    put(b"commit refs/heads/main\ncommitter T <t@example.com> 1700000000 +0000\ndata 1\nx\n")
    if converted:
        text = b"* text=auto eol=crlf\n"
        put(b"M 100644 inline .gitattributes\ndata %d\n%s\n" % (len(text), text))
    # a large file's text is a long one repeated: it is the writing that counts here
    long = body(rng, 1_000_000)
    for n in range(files):
        size = size_of(rng, mixed)
        text = body(rng, size) if size < 10000 else b"%d\n" % n + long[:size] + b"\n"
        put(b"M 100644 inline src/d%d/m%d/file%d.txt\ndata %d\n%s\n" % (n % 25, n // 100, n, len(text), text))
    child.stdin.close()
    if child.wait():
        sys.exit("fast-import failed")


def measured(command, variables, log):
    """Seconds, processor seconds, peak memory in MB, output."""
    start = time.monotonic()
    with open(log, "wb") as out:
        child = subprocess.Popen(command, env={**os.environ, **ISOLATED, **variables}, stdout=out, stderr=subprocess.STDOUT)
        _, status, use = os.wait4(child.pid, 0)
        child.returncode = os.waitstatus_to_exitcode(status)
    seconds = time.monotonic() - start
    with open(log, "rb") as said:
        said = said.read().decode(errors="replace")
    if child.returncode:
        sys.exit(f"{command[0]} failed: {said}")
    scale = 1 if sys.platform == "darwin" else 1024
    return seconds, use.ru_utime + use.ru_stime, use.ru_maxrss * scale / 1e6, said


def main():
    options = argparse.ArgumentParser()
    options.add_argument("program")
    options.add_argument("folder")
    options.add_argument("--files", default="1000,20000,100000")
    options.add_argument("--rounds", type=int, default=5)
    options.add_argument("--sizes", default="small,mixed")
    options.add_argument("--git", default="git")
    options = options.parse_args()
    root = os.path.abspath(options.folder)
    os.mkdir(root)
    try:
        print("files  sizes  line ends  who            all s   (min-max)      CPU s  files s  peak MB   load")
        for files in map(int, options.files.split(",")):
            for mixed in (size == "mixed" for size in options.sizes.split(",")):
                for converted in (False, True):
                    compare(options, root, files, mixed, converted)
    finally:
        shutil.rmtree(root)


def compare(options, root, files, mixed, converted):
    bare, log = os.path.join(root, "from.git"), os.path.join(root, "log")
    build(options.git, bare, files, mixed, converted)
    engine = [options.program, "--ignored", "--exact", "one_clone", "--nocapture"]
    kinds = ["git", "git, no files", "libgit2", "own writer"]
    results = {kind: [] for kind in kinds}
    loads = []
    for turn in range(-1, options.rounds):
        for at in range(len(kinds)):
            kind = kinds[(at + turn) % len(kinds)]
            to = os.path.join(root, "to")
            address = "file://" + bare
            if kind.startswith("git"):
                more = ["--no-checkout"] if "no files" in kind else []
                got = measured([options.git, "clone", "-q", *more, address, to], {}, log)
            else:
                variables = {"SGD_CLONE_FROM": address, "SGD_CLONE_TO": to,
                             "SIMPLE_GIT_DESKTOP_CLONE_CHECKOUT": "writer" if kind == "own writer" else "libgit2"}
                got = measured(engine, variables, log)
                line = next(line for line in got[3].splitlines() if line.startswith("CLONE ") or " CLONE " in line)
                line = line[line.index("CLONE "):].split()
                got = (float(line[2]), got[1], got[2], float(line[4]))
            # everybody wrote every file
            if "no files" not in kind and turn == -1:
                count = sum(len(names) for folder, _, names in os.walk(to) if "/.git" not in folder)
                if count != files + converted:
                    sys.exit(f"{kind}: {count} files instead of {files + converted}")
            shutil.rmtree(to)
            if turn >= 0:
                results[kind].append(got)
                loads.append(os.getloadavg()[0])
    middle = lambda kind, at: statistics.median(got[at] for got in results[kind])
    for kind in kinds:
        if kind == "git, no files":
            continue
        alone = middle("git", 0) - middle("git, no files", 0) if kind == "git" else middle(kind, 3)
        times = [got[0] for got in results[kind]]
        print(f"{files:<6} {'mixed' if mixed else 'small'}  {'converted' if converted else 'as stored'}  {kind:<12} "
              f"{middle(kind, 0):7.3f}  ({min(times):.3f}-{max(times):.3f})  {middle(kind, 1):7.3f}  {alone:7.3f}  "
              f"{middle(kind, 2):7.1f}   {min(loads):.0f}-{max(loads):.0f}", flush=True)
    shutil.rmtree(bare)


main()
