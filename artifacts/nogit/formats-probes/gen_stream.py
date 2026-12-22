"""fast-import stream: FILES files in 100 folders, then COMMITS commits touching 3 files each (fixed seed, example.com)."""
import random, sys
files, commits = int(sys.argv[1]), int(sys.argv[2])
rng = random.Random(20261221)
out = sys.stdout.buffer
t = 1600000000
def data(b):
    out.write(b"data %d\n" % len(b)); out.write(b); out.write(b"\n")
paths = [f"d{i % 100:02d}/f{i:06d}.txt" for i in range(files)]
mark = 0
def commit(changes, msg, parent):
    global t, mark
    mark += 1
    out.write(b"commit refs/heads/main\nmark :%d\n" % mark)
    out.write(b"author Bench Author <bench@example.com> %d +0000\n" % t)
    out.write(b"committer Bench Author <bench@example.com> %d +0000\n" % t)
    data(msg.encode())
    if parent:
        out.write(b"from :%d\n" % parent)
    for p, content in changes:
        out.write(b"M 100644 inline %s\n" % p.encode()); data(content)
    t += 60
    return mark
last = commit([(p, (f"{p}\n" + "line\n" * 5).encode()) for p in paths], "initial", None)
for c in range(commits):
    ch = []
    for p in rng.sample(paths, 3):
        ch.append((p, (f"{p} rev {c}\n" + "line\n" * rng.randint(1, 8)).encode()))
    last = commit(ch, f"change {c}", last)
out.write(b"reset refs/heads/feature\nfrom :%d\n\n" % (last - 50))
