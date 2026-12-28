"""What Git says about a folder on a share, by the spelling of its path. Only Git is asked.

python git_places.py <git> [<letter that is connected to the top of C:, such as S:>]
Everything is made in a temporary folder of its own, which is removed at the end.
"""
import os
import subprocess
import sys
import tempfile

GIT = sys.argv[1] if len(sys.argv) > 1 else "git"
DRIVE = sys.argv[2] if len(sys.argv) > 2 else ""
WINDOWS = os.name == "nt"
KEEP = {k: v for k, v in os.environ.items() if not k.upper().startswith("GIT_")}


class Rows:
    def __init__(self, top):
        self.top = top
        self.empty = os.path.join(top, "empty")
        open(self.empty, "w").close()
        self.count = 0
        self.opened = {}

    def run(self, allowed, at, args):
        """Git with a global file of its own that allows these folders."""
        settings = os.path.join(self.top, "settings")
        with open(settings, "w", encoding="utf-8", newline="\n") as file:
            file.write("[user]\n\tname = a\n\temail = a@example.com\n[init]\n\tdefaultBranch = main\n")
            for place in allowed:
                file.write('[safe]\n\tdirectory = "%s"\n' % place.replace("\\", "\\\\"))
        env = dict(KEEP, GIT_CONFIG_GLOBAL=settings, GIT_CONFIG_NOSYSTEM="1", GIT_TERMINAL_PROMPT="0", LC_ALL="C")
        command = [GIT] + (["-C", at] if at else []) + args
        return subprocess.run(command, env=env, cwd=self.top, capture_output=True, timeout=120)

    def must(self, at, *args):
        done = self.run([], at, list(args))
        if done.returncode:
            raise SystemExit("the fixture failed: %s\n%s" % (args, done.stderr.decode("utf-8", "replace")))
        return done.stdout.decode("utf-8", "replace").strip()

    def ask(self, what, spelling, place, at, args):
        """Without an entry, with the entry as the path is written, with slashes, with Git's prefix for a share, with `*`."""
        slashed = place.replace("\\", "/")
        entries = [("no entry", [])]
        for entry in dict.fromkeys([place, slashed, "%(prefix)/" + slashed, "*"]):
            entries.append((entry, [entry]))
        for name, allowed in entries:
            self.count += 1
            new = os.path.join(self.top, "new-%d" % self.count).replace("\\", "/")
            done = self.run(allowed, at, [new if word == "{new}" else word for word in args])
            said = [
                line
                for line in done.stderr.decode("utf-8", "replace").splitlines()
                if line.startswith(("fatal:", "error:")) or "non-local" in line
            ]
            text = "%-16s %-10s %-52s rc %3d  %s" % (what, spelling, name, done.returncode, " | ".join(said[:2]))
            print(text.replace(self.top.replace("\\", "/")[3 if WINDOWS else 0 :], "<top>").replace(self.top, "<top>"), flush=True)
            if name == "no entry":
                self.opened[(what, spelling)] = done.returncode == 0

    def repository(self, name):
        folder = os.path.join(self.top, name).replace("\\", "/")
        self.must(None, "init", "-q", folder)
        with open(os.path.join(folder, "a.txt"), "w") as file:
            file.write(name + "\n")
        self.must(folder, "add", "a.txt")
        self.must(folder, "commit", "-q", "-m", "one")
        return folder


def spellings(path):
    local = path.replace("\\", "/")
    found = [("local", local)]
    if WINDOWS:
        below = local[0] + "$" + local[2:]
        found += [
            ("//host", "//localhost/" + below),
            ("\\\\host", ("//localhost/" + below).replace("/", "\\")),
            ("//?/UNC", "//?/UNC/localhost/" + below),
            ("\\\\?\\UNC", ("//?/UNC/localhost/" + below).replace("/", "\\")),
            ("//address", "//127.0.0.1/" + below),
        ]
        if DRIVE and local[0].upper() == "C":
            found.append(("drive", DRIVE + local[2:]))
    return found


def main():
    with tempfile.TemporaryDirectory(prefix="git-places-", ignore_cleanup_errors=True) as top:
        top = os.path.realpath(top)
        rows = Rows(top)
        print(rows.must(None, "--version"), "| disk", top[:2] if WINDOWS else "/", "| drive", DRIVE or "none")

        plain = rows.repository("plain")
        for spelling, place in spellings(plain):
            if WINDOWS and not os.path.isdir(place):
                print("not reachable here, so not asked:", spelling)
                continue
            rows.ask("open", spelling, place, place, ["rev-parse", "--show-toplevel"])

        bare = os.path.join(top, "bare.git").replace("\\", "/")
        rows.must(None, "clone", "-q", "--bare", plain, bare)
        user = rows.repository("user")
        for spelling, place in spellings(bare):
            if WINDOWS and not os.path.isdir(place):
                continue
            addresses = [("", place)]
            slashed = place.replace("\\", "/")
            if "?" not in slashed:
                addresses.append((" file:", "file:" + (slashed if slashed.startswith("//") else "///" + slashed.lstrip("/"))))
            for kind, address in addresses:
                rows.ask("ls-remote" + kind, spelling, place, None, ["ls-remote", address])
                rows.ask("fetch" + kind, spelling, place, user, ["fetch", "-q", address, "HEAD"])
                rows.ask("push" + kind, spelling, place, user, ["push", "-q", "--force", address, "HEAD:refs/heads/new"])
                rows.ask("clone" + kind, spelling, place, None, ["clone", "-q", "--no-local", address, "{new}"])

        for spelling, place in spellings(plain + "/.git"):
            if WINDOWS and not os.path.isdir(place):
                continue
            pointing = os.path.join(top, "pointing-" + str(rows.count)).replace("\\", "/")
            os.mkdir(pointing)
            with open(os.path.join(pointing, ".git"), "w", newline="\n") as file:
                file.write("gitdir: %s\n" % place)
            rows.ask(".git file", spelling, place, pointing, ["rev-parse", "HEAD"])

        missing = [name for (name, spelling), opened in rows.opened.items() if spelling == "local" and not opened]
        shares = {spelling for (_, spelling) in rows.opened if spelling != "local"}
        print("RESULT | %d rows, spellings of a share: %s" % (rows.count, ", ".join(sorted(shares)) or "none"))
        if missing:
            raise SystemExit("a folder of this disk was not opened: %s" % ", ".join(missing))


main()
