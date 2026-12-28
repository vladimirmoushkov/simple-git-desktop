"""Where the half of an answer falls: halves.py GIT FOLDER [ROUNDS [REPOSITORIES]]. Makes the repositories of native_silent_server in FOLDER
(new, empty), asks `git upload-pack --stateless-rpc` as the engine does, ROUNDS times for a fetch and for a clone, and says for
each answer how its packets are split and what lies at the half of it. This computer only; needs Python and Git alone."""
import collections, os, subprocess, sys

git, folder, rounds = sys.argv[1], os.path.abspath(sys.argv[2]), int(sys.argv[3]) if len(sys.argv) > 3 else 200
env = dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
           GIT_AUTHOR_NAME="Transport Tests", GIT_AUTHOR_EMAIL="transport-tests@example.com",
           GIT_COMMITTER_NAME="Transport Tests", GIT_COMMITTER_EMAIL="transport-tests@example.com")
env.pop("GIT_EXEC_PATH", None)


def run(*args, cwd=folder, input=None):
    return subprocess.run([git, *args], cwd=cwd, env=env, input=input, capture_output=True, check=True).stdout


print(run("--version").decode().strip(), sys.platform)

def repository(number):
    """The two commits of the test, made at another time: the size of the pack goes with the date. The tip and the first commit."""
    work, bare = os.path.join(folder, f"work-{number}"), f"a-{number}.git"
    os.makedirs(work)
    env["GIT_AUTHOR_DATE"] = env["GIT_COMMITTER_DATE"] = f"{1798480000 + number * 7919} +0000"
    run("init", "-q", "--initial-branch=main", cwd=work)
    for name, text, message in (("a.txt", "a\n", "one"), ("served.txt", "served", "served")):
        with open(os.path.join(work, name), "w", newline="") as file:
            file.write(text)
        run("add", "--", name, cwd=work)
        run("commit", "-q", "-m", message, cwd=work)
    run("init", "-q", "--bare", "--initial-branch=main", bare)
    run("push", "-q", os.path.join(folder, bare), "main", cwd=work)
    return os.path.join(folder, bare), *(run("rev-parse", name, cwd=work).decode().strip() for name in ("main", "main~1"))


def line(text):
    return b"%04x" % (len(text) + 4) + text


def request(operation, tip, first):
    want = line(f"want {tip} multi_ack_detailed side-band-64k include-tag thin-pack ofs-delta \n".encode()) + b"0000"
    # (the reader's own first commit is the same one when both were made within a second)
    own = {"clone": None, "fetch": "1" * 40, "fetch, first commit in common": first}[operation]
    have = line(f"have {own}\n".encode()) if own else b""
    return want + have + line(b"done\n")


def packets(body):
    at = 0
    while at < len(body):
        size = int(body[at:at + 4], 16)
        end = at + max(size, 4)
        kind = "flush" if size < 4 else {b"\1": "pack", b"\2": "progress", b"\3": "error"}.get(body[at + 4:at + 5], "line")
        yield at, end, kind
        at = end


repositories = [repository(number) for number in range(int(sys.argv[4]) if len(sys.argv) > 4 else 1)]
for operation in ("clone", "fetch", "fetch, first commit in common"):
    shapes, places, sizes, distances, example = *(collections.Counter() for _ in range(4)), {}
    for number in range(rounds):
        bare, tip, first = repositories[number % len(repositories)]
        body = run("upload-pack", "--stateless-rpc", bare, input=request(operation, tip, first))
        found = list(packets(body))
        half = len(body) // 2
        pack = next(at for at, end, kind in found if kind == "pack" and end - at > 5)
        at, end, kind = next(p for p in found if p[0] <= half < p[1])
        where = ("BEFORE THE PACK, " if half <= pack else "after its first byte, ") + (f"exactly before a packet ({kind})" if at == half else f"inside a packet ({kind})")
        shape = " ".join(f"{kind}:{end - at}" for at, end, kind in found)
        shapes[shape] += 1
        sizes[len(body)] += 1
        places[where] += 1
        distances[min(abs(half - p[0]) for p in found if p[0] <= pack)] += 1
        example.setdefault(where, (len(body), half, shape))
    print(f"== {operation}: {rounds} answers of {len(repositories)} repositories, {len(shapes)} shapes, sizes {min(sizes)} to {max(sizes)}")
    for where, count in places.most_common():
        print(f"{count:5}  {where}   e.g. {example[where][0]} bytes, half {example[where][1]}: {example[where][2]}")
    print("   bytes from the half to the nearest boundary before the pack:", " ".join(f"{d}:{n}" for d, n in sorted(distances.items())))
    for shape, count in shapes.most_common(4):
        print(f"   shape {count:4}x: {shape}")
