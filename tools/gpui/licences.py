#!/usr/bin/env python3
"""Licence audit and licence bundle of the Rust edition.

Reads the dependency graph of the `sgd_app` binary from Cargo for Windows, macOS and Linux, checks every crate's
licence against GPL-3.0-or-later, and writes (or checks) `licenses/THIRD-PARTY-LICENSES.txt`: the name, version and
licence of every crate that is linked into a release build, with the full licence and NOTICE texts those licences
require, plus the components that are not crates (fonts, icons, libgit2 and the C code inside -sys crates).

    python tools/gpui/licences.py audit              # the report; exit 1 on a licence that cannot ship
    python tools/gpui/licences.py generate           # writes licenses/THIRD-PARTY-LICENSES.txt
    python tools/gpui/licences.py check              # exit 1 when the committed bundle is out of date
    python tools/gpui/licences.py stage <folder>     # copies LICENSE, NOTICE, THIRD-PARTY-NOTICES.md, the bundle and
                                                     # the font and icon licences into a package's licence folder
                                                     # (no Cargo needed: the hook for packaging scripts)

Needs `cargo` and the dependencies' sources in the cargo home (`cargo fetch` does it); never uses the network on its
own. The bundle is deterministic: the same Cargo.lock and the same repository files give the same bytes on every host
(sorted, LF line endings, no paths).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
BUNDLE = REPO / "licenses" / "THIRD-PARTY-LICENSES.txt"
ROOT_PACKAGE = "sgd_app"
TARGETS = {
    "Windows": "x86_64-pc-windows-msvc",
    "macOS": "aarch64-apple-darwin",
    "Linux": "x86_64-unknown-linux-gnu",
}

# --- SPDX identifiers and what we decide about them ---------------------------------------------------------------

# Identifiers whose terms can be met together with GPL-3.0-or-later. Value: the obligation class, used to pick one
# option of an OR (the lowest wins: fewest conditions on the distributor).
COMPATIBLE = {
    "0BSD": 0, "CC0-1.0": 0, "Unlicense": 0, "MIT-0": 0, "WTFPL": 0,
    "MIT": 1.0, "ISC": 1.1, "Zlib": 1.2, "BSD-2-Clause": 1.3, "BSD-3-Clause": 1.4, "BSL-1.0": 1.5, "Unicode-3.0": 1.6,
    "Unicode-DFS-2016": 1.6, "NCSA": 1.6, "bzip2-1.0.6": 1.6, "libpng-2.0": 1.6, "FTL": 1.6,
    "CDLA-Permissive-2.0": 1.6, "Apache-2.0": 2, "OFL-1.1": 2, "MPL-2.0": 3, "LGPL-2.1-or-later": 4,
    "LGPL-3.0-or-later": 4, "LGPL-2.1": 4, "LGPL-3.0": 4, "GPL-3.0-or-later": 5, "GPL-3.0": 5, "AGPL-3.0-or-later": 6,
    "AGPL-3.0": 6, "GPL-2.0-or-later": 5,
}
# Exceptions that only widen what a licence allows.
EXCEPTIONS_OK = {"LLVM-exception", "GCC-exception-3.1", "Classpath-exception-2.0", "Bison-exception-2.2",
                 "Font-exception-2.0", "Autoconf-exception-3.0"}
# Known not to be combinable with GPL-3.0-or-later (or not distributable at all).
INCOMPATIBLE = {"OpenSSL": "the OpenSSL licence's advertising clause is not compatible with the GPL",
                "SSLeay": "the SSLeay licence's advertising clause is not compatible with the GPL",
                "GPL-2.0-only": "GPL-2.0-only cannot be combined with GPL-3.0-or-later",
                "GPL-2.0": "GPL-2.0 without 'or later' cannot be combined with GPL-3.0-or-later",
                "AGPL-1.0": "AGPL-1.0 is not compatible with GPL-3.0",
                "SSPL-1.0": "SSPL is not a free-software licence", "BUSL-1.1": "not a free-software licence",
                "Proprietary": "proprietary"}

# Crates whose Cargo.toml licence expression is wrong, missing or only a pointer to a file. The key is the crate name
# (all versions); the value is (expression, why). Keep it short and explain every entry.
OVERRIDES: dict[str, tuple[str, str]] = {}

# Crates whose build script compiles another crate's bundled source into the program: {crate: [build dependencies]}.
COMPILED_BY_BUILD_SCRIPT = {"openssl-sys": ["openssl-src"]}

# Components that are not crates. (title, licence, why it is in the build, [(file relative to the repository, label)]).
EXTRA_COMPONENTS = [
    ("Inter 3.019 (fonts embedded in the app)", "OFL-1.1", "interface font, crates/sgd_app/assets/fonts",
     ["crates/sgd_app/assets/fonts/Inter-OFL.txt"]),
    ("JetBrains Mono 2.304 (fonts embedded in the app)", "OFL-1.1", "diff and code font, crates/sgd_app/assets/fonts",
     ["crates/sgd_app/assets/fonts/JetBrainsMono-OFL.txt"]),
    ("Lucide icons (SVG files embedded in the app)", "ISC", "icons, crates/sgd_app/assets/icons",
     ["design/LUCIDE-LICENSE.txt"]),
]

# Packages whose crate bundles C (or other non-Rust) code with licences of its own. For each: the licence files to
# include, relative to the crate's folder, and a note. Any other file that looks like a licence file anywhere below
# the crate (vendored C libraries) is found by the scan in `vendored_files` and listed in the audit.
VENDORED_NOTES = {
    "libgit2-sys": "includes libgit2: GPL-2.0 with the linking exception, and the licences of the libraries it bundles",
    "libz-sys": "includes zlib (Zlib licence)",
    "freetype-sys": "includes FreeType (FreeType License)",
    "ring": "includes BoringSSL code (Apache-2.0, ISC) and fiat-crypto (MIT)",
    "tree-sitter": "includes the tree-sitter runtime in C (MIT)",
    "openssl-src": "includes the OpenSSL 3 sources, built into the app on Windows and macOS (Apache-2.0)",
    "libssh2-sys": "includes libssh2 (BSD-3-Clause)",
}

# Vendored licence files that belong to code the build does not compile (test data, build scripts, other toolchains):
# (crate, path prefix inside the crate).
NOT_COMPILED = [
    ("libgit2-sys", "libgit2/deps/winhttp/"),  # an import library for MinGW builds; not used with MSVC or on Unix
    ("libz-sys", "src/zlib/contrib/"),
    ("harfrust", "scripts/"),
    # build-time Perl of the OpenSSL build (Text::Template's licence; copyright.pm matches the file name pattern)
    ("openssl-src", "openssl/external/perl/"),
    ("openssl-src", "openssl/util/perl/"),
]
PROJECT_PAGE = "https://github.com/vladimirmoushkov/simple-git-desktop"  # UpdateCheck.ProjectSlug / update_check.rs

# Crates that must not be linked, by name. `openssl` (the Rust wrapper) and `native-tls` are not needed anywhere: libgit2
# and libssh2 call OpenSSL through `openssl-sys`. `banned_reason` has the rules that depend on a version.
FORBIDDEN_CRATES = {"openssl", "native-tls"}


def banned_reason(pkg) -> str | None:
    """Why `pkg` must not be linked, or None.

    The licence that conflicts with the GPL is the one of OpenSSL 1.x and older (the OpenSSL and SSLeay licences with
    their advertising clause). OpenSSL 3 is Apache-2.0, which this project accepts. So `openssl-src` (the crate that
    builds OpenSSL from source; its version is `<OpenSSL major>00.<minor>.<patch>+<OpenSSL version>`) is allowed from
    300 on. `openssl-sys` is allowed because crates/sgd_core/build.rs fails the build when the OpenSSL it links is older
    than 3. `libssh2-sys` is allowed: libssh2 is BSD-3-Clause."""
    name, version = pkg["name"], pkg["version"]
    if name in FORBIDDEN_CRATES:
        return "this crate must not be linked (see FORBIDDEN_CRATES)"
    if name == "openssl-src":
        try:
            major = int(version.split(".")[0])
        except ValueError:
            major = 0
        if major < 300:
            return f"openssl-src {version} builds OpenSSL before 3, whose licence cannot be combined with the GPL"
    return None


REVIEWED = [
    "libgit2/COPYING also carries the OpenSSL and SSLeay licence for 'portions of the OpenSSL headers' "
    "(src/libgit2/streams/openssl_dynamic.h). The conflict with the GPL is the licence of OpenSSL 1.x and older "
    "(advertising clause), and that is what this audit refuses: openssl-src before 300 is banned (banned_reason), and "
    "crates/sgd_core/build.rs fails the build when the OpenSSL that openssl-sys links is older than 3. OpenSSL 3 is "
    "Apache-2.0. The body of openssl_dynamic.h (the header is included, the code is not) and all of openssl_dynamic.c are "
    "guarded by GIT_OPENSSL_DYNAMIC, which libgit2-sys's build.rs never defines (it defines GIT_OPENSSL for the OpenSSL "
    "backend on Linux, GIT_WINHTTP on Windows and GIT_SECURE_TRANSPORT on macOS), so nothing of the code under that "
    "licence is compiled. The text still ships in the bundle, because it is part of libgit2's licence file.",
    "OpenSSL 3 (openssl-src 300+ on Windows and macOS, built into the app; the distribution's libssl3 on Linux, which "
    "the packages depend on) is Apache-2.0 and has no NOTICE file, so Apache-2.0 section 4(d) asks for nothing beyond "
    "the licence text, which the bundle has (openssl-src's openssl/LICENSE.txt). libssh2 (libssh2-sys, built from its "
    "bundled source) is BSD-3-Clause; its COPYING is in the bundle. The Perl files of openssl-src (openssl/external/perl "
    "and openssl/util/perl) only run during the build and are listed in NOT_COMPILED.",
    "libgit2 is GPL-2.0 (not 'or later') with a linking exception that allows linking into a program under "
    "other terms; the app (GPL-3.0-or-later) links it, which the exception permits. Changes to libgit2 itself "
    "stay GPL-2.0 with the same exception.",
    "libgit2 2.0 bundles Git's reftable library (libgit2/deps/reftable): BSD-3-Clause, Copyright (c) 2020, Google LLC. "
    "Its LICENSE is in the bundle (the scan of vendored code finds it), and THIRD-PARTY-NOTICES.md names it.",
    "The app changes libgit2 in fifty-eight files: third_party/libgit2-sys is the published libgit2-sys 0.19.0+2.0.0 "
    "(checksum of the .crate in its README) with a small patch to libgit2's src/libgit2/sysdir.c, so that "
    "git_win32__find_system_dirs finds no folders instead of looking for git.exe or git.cmd on PATH and in Git for "
    "Windows' registry key; patches to src/libgit2/transports/winhttp.c, src/libgit2/transports/http.c and src/util/net.c, so that WinHTTP and "
    "the redirect rule behave as the app's network policy needs (redirects stay on the server, the Windows account is "
    "never used unasked, one certificate per request, the timeouts libgit2 sets); and patches to src/libgit2/config.c "
    "and config_file.c, so that a setting without a value does not crash; and patches to src/libgit2/transports/credential.c, "
    "ssh_libssh2.c and include/git2/credential.h (with a declaration in the crate's lib.rs), so that the SSH agent can be asked for "
    "the one key a public key file names; and a patch to src/libgit2/attr.c, so that an attribute lookup does not resolve the folder "
    "of every file again (the checkout of a large tree took three times as long); and a patch to src/libgit2/diff_generate.c, so that a "
    "status or a diff never writes the index unless its caller asks; and a patch to src/libgit2/repository.c, so that "
    "a repository folder as long as libgit2 1.9 allowed still opens on Windows; and patches to src/util/posix.c, posix.h, filebuf.c and src/libgit2/odb_loose.c, indexer.c, refdb_fs.c and index.c, so that the app says which files are flushed to the disk; and patches to src/util/filebuf.c, posix.c, posix.h and deps/reftable/system.c, so that a lock name that macOS kept and nobody holds stops no write; and a patch to src/libgit2/tree.c, so that an index with a file and a folder of one name is not written as a tree that lost one of them; and a patch to src/libgit2/pack-objects.c, so that a push can be cancelled while its pack is made; and patches to src/libgit2/transports/http.c, httpclient.c, httpclient.h, httpparser.h, src/libgit2/streams and include/git2/sys/stream.h, so that a push goes out on the connection the list of references came on; and patches to src/libgit2/transports/http.c, httpclient.c, httpclient.h, src/libgit2/streams and include/git2/sys/stream.h, so that a push arrives when the server asks for a sign-in only at the push, and to src/libgit2/transports/winhttp.c for the same on Windows; and a patch to src/libgit2/transports/httpclient.c, so that closing a connection does not replace what went wrong before; and patches to src/libgit2/transports/http.c, httpclient.c, httpclient.h and winhttp.c, so that the app knows when a server that limits requests may be asked again; and patches to src/libgit2/refdb_reftable.c, include/git2/sys/refdb_backend.h and "
    "deps/reftable/reftable-system.h, reftable-stack.h, stack.c, system.c and writer.c (BSD-3-Clause: the notices are kept and the changes marked), so that a "
    "reftable store that cannot be read is never taken for an empty one, time zones and name patterns are read as Git does, a written reflog keeps the store's order, several references can be written at once, a refused write leaves no lock, Git can delete a table that is open on Windows and a table is flushed with its end; and patches to src/libgit2/refdb.c, refdb.h, refdb_fs.c and transaction.c, so that a reflog that exists always gets its line; and a patch to src/util/win32/posix_w32.c, so that Git can replace a file on Windows that is just being read; and a patch to src/libgit2/streams/socket.c, so that a small request is sent at once; and a patch to src/libgit2/revwalk.c, so that a fetch sorts the commits it tells the server about once; and a patch to src/libgit2/index.c, so that an index extension libgit2 does not know is not written back; and a patch to src/libgit2/transports/httpclient.c and httpclient.h, so that a server's "
    "authentication challenge in an answer that refuses nothing does not end the program, an http address uses its proxy, and a connection the server closed is opened again; and patches to src/libgit2/streams/openssl.c and src/libgit2/stream.h, so that a timeout over TLS is known as one; and patches to src/libgit2/merge_file.c and include/git2/merge.h, so that a merge can use the histogram diff as Git does and an empty file keeps its label in a conflict. The patched source is in the repository (the GPL-2.0 source obligation is met by it), "
    "the crate's LICENSE files and libgit2/COPYING are unchanged, and the README next to it has the diff.",
    "self_cell: 'Apache-2.0 OR GPL-2.0-only': used under Apache-2.0 (GPL-2.0-only cannot be combined with GPL-3.0).",
    "ring: Apache-2.0 AND ISC; its LICENSE files (ISC, Apache-2.0 from BoringSSL, MIT for fiat) are in the bundle; "
    "ring 0.17.14 carries no OpenSSL-licensed files.",
    "freetype-sys (Linux only): its bundled FreeType is under the FreeType License or GPL-2.0; used under the "
    "FreeType License (FTL), whose credit clause the bundle's text satisfies. FTL is compatible with GPL-3.0.",
    "option-ext (MPL-2.0): file-level copyleft; unmodified from crates.io, source address in the bundle.",
]
TEMPLATES = Path(__file__).resolve().parent / "licence-templates"

LICENCE_NAME = re.compile(
    r"^(licen[cs]e|copying|unlicen[cs]e|notice|copyright|patents)([-_.].*)?$|^licen[cs]e[-_.]", re.IGNORECASE)
SKIP_DIRS = {"target", ".git", "node_modules", "tests", "test", "testdata", "examples", "benches", "docs", "fuzz"}


# --- SPDX expressions ------------------------------------------------------------------------------------------------


def tokenize(expr: str) -> list[str]:
    expr = expr.replace("/", " OR ")  # old crates write MIT/Apache-2.0
    return re.findall(r"\(|\)|[^\s()]+", expr)


def parse(tokens: list[str], pos: int = 0):
    """Returns (tree, next position). A tree is a string, ('OR'|'AND', [trees]) or ('WITH', id, exception)."""

    def parse_or(i):
        items = []
        node, i = parse_and(i)
        items.append(node)
        while i < len(tokens) and tokens[i].upper() == "OR":
            node, i = parse_and(i + 1)
            items.append(node)
        return (items[0] if len(items) == 1 else ("OR", items)), i

    def parse_and(i):
        items = []
        node, i = parse_with(i)
        items.append(node)
        while i < len(tokens) and tokens[i].upper() == "AND":
            node, i = parse_with(i + 1)
            items.append(node)
        return (items[0] if len(items) == 1 else ("AND", items)), i

    def parse_with(i):
        node, i = parse_atom(i)
        if i < len(tokens) and tokens[i].upper() == "WITH":
            return ("WITH", node, tokens[i + 1]), i + 2
        return node, i

    def parse_atom(i):
        if tokens[i] == "(":
            node, i = parse_or(i + 1)
            if i >= len(tokens) or tokens[i] != ")":
                raise ValueError("missing )")
            return node, i + 1
        return tokens[i], i + 1

    node, i = parse_or(pos)
    if i != len(tokens):
        raise ValueError(f"unexpected {tokens[i]!r}")
    return node, i


def ident_ok(ident: str):
    """(rank, problem) of one identifier. rank is None when it cannot ship."""
    ident = ident.rstrip("+") if ident.endswith("+") and ident[:-1] + "-or-later" not in COMPATIBLE else ident
    if ident in INCOMPATIBLE:
        return None, INCOMPATIBLE[ident]
    if ident in COMPATIBLE:
        return COMPATIBLE[ident], None
    m = re.fullmatch(r"(L?GPL)-(\d\.\d)\+", ident)
    if m and (f"{m.group(1)}-{m.group(2)}-or-later" in COMPATIBLE or m.group(2) in ("2.0", "2.1", "3.0")):
        return 5, None
    return None, f"unknown licence identifier {ident!r}: decide it by hand"


def elect(tree):
    """Chooses the options of every OR. Returns (rank, [identifiers that apply], [problems])."""
    if isinstance(tree, str):
        rank, problem = ident_ok(tree)
        return (rank if rank is not None else 99), [tree], ([problem] if problem else [])
    if tree[0] == "WITH":
        rank, ids, problems = elect(tree[1])
        if tree[2] not in EXCEPTIONS_OK:
            problems = problems + [f"unknown exception {tree[2]!r}: decide it by hand"]
        return rank, [f"{ids[0]} WITH {tree[2]}"], problems
    results = [elect(t) for t in tree[1]]
    if tree[0] == "AND":
        ids = [i for r in results for i in r[1]]
        return max(r[0] for r in results), ids, [p for r in results for p in r[2]]
    ok = [r for r in results if not r[2]]
    if ok:  # an OR: take the option with the fewest obligations; ties keep the written order
        best = min(ok, key=lambda r: r[0])
        return best
    return results[0][0], results[0][1], results[0][2]


# --- Cargo ------------------------------------------------------------------------------------------------------------


def run(cmd: list[str]) -> str:
    done = subprocess.run(cmd, cwd=REPO, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)
    if done.returncode != 0:
        sys.exit(f"{' '.join(cmd)} failed:\n{done.stderr.decode('utf-8', 'replace')}")
    return done.stdout.decode("utf-8")


def cargo_flags() -> list[str]:
    return ["--locked"] + (["--offline"] if os.environ.get("LICENCES_OFFLINE", "1") != "0" else [])


def linked_packages(target: str):
    """Packages linked into sgd_app for `target`: the normal-dependency closure, without proc macros and build
    scripts. `cargo tree` knows which features sgd_app alone enables (metadata unifies the whole workspace, test
    features included); metadata knows which packages are proc macros."""
    meta = json.loads(run(["cargo", "metadata", "--format-version", "1", "--filter-platform", target] + cargo_flags()))
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = next(p["id"] for p in meta["packages"] if p["name"] == ROOT_PACKAGE)
    seen, stack = set(), [root]
    while stack:
        pid = stack.pop()
        if pid in seen:
            continue
        pkg = packages[pid]
        if any("proc-macro" in t["kind"] for t in pkg["targets"]):
            continue
        seen.add(pid)
        for dep in nodes[pid]["deps"]:
            if any(k["kind"] is None for k in dep["dep_kinds"]):
                stack.append(dep["pkg"])
    tree = run(["cargo", "tree", "-p", ROOT_PACKAGE, "-e", "normal", "--target", target, "--prefix", "none",
                "-f", "{p}"] + cargo_flags())
    in_tree = set()
    for line in tree.splitlines():
        m = re.match(r"(\S+) v(\S+)", line)
        if m:
            in_tree.add((m.group(1), m.group(2)))
    linked = [packages[p] for p in seen if (packages[p]["name"], packages[p]["version"]) in in_tree]
    # Build dependencies whose code the build script compiles into the program (they are not "linked" crates, but their
    # source is in the binary): openssl-src is OpenSSL 3, built by openssl-sys where its `vendored` feature is on.
    # `cargo metadata` resolves features for every platform; `cargo tree` knows that Linux does not build openssl-src.
    built = set()
    for line in run(["cargo", "tree", "-p", ROOT_PACKAGE, "-e", "normal,build", "--target", target, "--prefix", "none",
                     "-f", "{p}"] + cargo_flags()).splitlines():
        m = re.match(r"(\S+) v(\S+)", line)
        if m:
            built.add((m.group(1), m.group(2)))
    names = {p["name"] for p in linked}
    for pkg in list(linked):
        for wanted in COMPILED_BY_BUILD_SCRIPT.get(pkg["name"], ()):
            for dep in nodes[pkg["id"]]["deps"]:
                if packages[dep["pkg"]]["name"] == wanted and any(k["kind"] == "build" for k in dep["dep_kinds"]):
                    if wanted not in names and (wanted, packages[dep["pkg"]]["version"]) in built:
                        linked.append(packages[dep["pkg"]])
                        names.add(wanted)
    return linked


def collect():
    """{(name, version): {'pkg': package, 'platforms': set of labels}}"""
    from concurrent.futures import ThreadPoolExecutor

    out = {}
    with ThreadPoolExecutor(max_workers=len(TARGETS)) as pool:
        results = list(pool.map(lambda item: (item[0], linked_packages(item[1])), TARGETS.items()))
    for label, packages in results:
        for pkg in packages:
            entry = out.setdefault((pkg["name"], pkg["version"]), {"pkg": pkg, "platforms": set()})
            entry["platforms"].add(label)
    return out


# --- Licence files ----------------------------------------------------------------------------------------------------


def read_text(path: Path) -> str | None:
    try:
        data = path.read_bytes()
    except OSError:
        return None
    if len(data) < 200 and b"\n" not in data.strip() and not data.strip().startswith(b"#"):
        # A symlink that a checkout turned into a file holding the target path.
        target = (path.parent / data.decode("utf-8", "replace").strip()).resolve()
        if target != path and target.is_file():
            return read_text(target)
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        text = data.decode("latin-1")
    text = text.lstrip("\ufeff").replace("\r\n", "\n").replace("\r", "\n")
    return "\n".join(line.rstrip() for line in text.split("\n")).strip("\n") + "\n"


def licence_files(folder: Path, deep: bool) -> list[Path]:
    """Licence-like files in the crate's folder; with `deep`, below it too (vendored C code), skipping test data."""
    found = []
    if not folder.is_dir():
        return found
    for root, dirs, files in os.walk(folder):
        dirs[:] = sorted(d for d in dirs if d.lower() not in SKIP_DIRS) if deep else []
        for name in sorted(files):
            if LICENCE_NAME.match(name) and not name.lower().endswith((".rs", ".toml", ".c", ".h", ".py", ".sh")):
                found.append(Path(root) / name)
    return found


def crate_folder(pkg) -> Path:
    return Path(pkg["manifest_path"]).parent


def workspace_root_licences(pkg) -> list[Path]:
    """Crates of a git workspace (Zed, GPUI) often keep the licence files at the workspace root."""
    for parent in crate_folder(pkg).parents:
        if (parent / ".git").exists():
            return licence_files(parent, False)
    return []


def is_vendored(pkg) -> bool:
    """A third-party crate kept in the repository (third_party/), with the changes its README lists."""
    return pkg.get("source") is None and "third_party" in crate_folder(pkg).parts


def is_ours(pkg) -> bool:
    return pkg.get("source") is None and not is_vendored(pkg)


def copyright_holder(pkg) -> str:
    authors = [re.sub(r"\s*<[^>]*>", "", a).strip() for a in pkg.get("authors") or []]
    authors = [a for a in authors if a]
    return ", ".join(authors) if authors else f"the authors of {pkg['name']}"


# --- The report ----------------------------------------------------------------------------------------------------------


def analyse(entries):
    """Adds 'expr', 'elected', 'rank', 'problems', 'files', 'vendored', 'template' to every entry."""
    for (name, version), e in entries.items():
        pkg = e["pkg"]
        expr = pkg.get("license")
        note = ""
        if name in OVERRIDES:
            expr, note = OVERRIDES[name]
        e["declared"] = pkg.get("license") or ""
        e["expr"] = expr or ""
        e["note"] = note
        e["ours"] = is_ours(pkg)
        if not expr:
            e["rank"], e["elected"], e["problems"] = 99, [], ["no licence expression in Cargo.toml"]
        else:
            try:
                tree, _ = parse(tokenize(expr))
                e["rank"], e["elected"], e["problems"] = elect(tree)
            except (ValueError, IndexError) as error:
                e["rank"], e["elected"], e["problems"] = 99, [], [f"cannot read the expression: {error}"]
        e["files"], e["vendored"], e["template"], e["from_root"] = [], [], None, False
        banned = banned_reason(pkg)
        if banned:
            e["problems"] = e["problems"] + [banned]
        if e["ours"]:
            continue
        folder = crate_folder(pkg)
        own = licence_files(folder, False)
        e["files"] = own or workspace_root_licences(pkg)
        e["from_root"] = not own and bool(e["files"])
        skipped = [prefix for crate, prefix in NOT_COMPILED if crate == name]
        e["vendored"] = [f for f in licence_files(folder, True) if f not in own
                         and not any(f.relative_to(folder).as_posix().startswith(p) for p in skipped)]
        if not e["files"]:
            ids = [i for i in e["elected"] if " WITH " not in i]
            if len(ids) == 1 and (TEMPLATES / f"{ids[0]}.txt").is_file():
                e["template"] = ids[0]
            else:
                e["problems"] = e["problems"] + ["the crate carries no licence file and there is no template for "
                                                 + (" + ".join(e["elected"]) or "its licence")]
    return entries


def source_label(pkg) -> str:
    src = pkg.get("source") or ""
    if is_vendored(pkg):
        return f"third_party/{pkg['name']} in the repository: the crates.io release with the changes its README.md (libgit2-sys) or PATCHED.md (git2) lists"
    if src.startswith("git+"):
        url, _, rev = src[4:].partition("#")
        return f"{url.split('?')[0]} @ {rev[:10]}"
    return "crates.io" if "crates.io" in src else (src or "path")


def gather(entries):
    """Every distinct licence text: {hash: text}, {hash: [users]}, {hash: file label}."""
    texts: dict[str, str] = {}
    users: dict[str, list[str]] = {}
    labels: dict[str, str] = {}

    def add(text: str, user: str, label: str):
        h = hashlib.sha256(text.encode("utf-8")).hexdigest()
        texts[h] = text
        if user not in users.setdefault(h, []):
            users[h].append(user)
        labels.setdefault(h, label)

    for (name, version), e in sorted(entries.items()):
        if e["ours"]:
            continue
        user = f"{name} {version}"
        folder = crate_folder(e["pkg"])
        for f in list(e["files"]) + list(e["vendored"]):
            text = read_text(f)
            if text and len(text.strip()) > 20:
                try:
                    rel = f.relative_to(folder).as_posix()
                except ValueError:
                    rel = f.name
                add(text, user, rel)
        if e["template"]:
            template = (TEMPLATES / f"{e['template']}.txt").read_text(encoding="utf-8")
            text = template.replace("{copyright}", copyright_holder(e["pkg"]))
            add(text, f"{user} (the crate ships no licence file: standard {e['template']} text, "
                      f"authors from Cargo.toml; {e['pkg'].get('repository') or 'no repository given'})",
                f"{e['template']} (standard text)")
    for title, licence, why, files in EXTRA_COMPONENTS:
        for rel in files:
            text = read_text(REPO / rel)
            if text is None:
                sys.exit(f"missing licence file {rel} for {title}")
            add(text, title, Path(rel).name)
    return texts, users, labels


REVIEW_PATTERNS = [
    (r"OpenSSL License|original SSLeay|SSLeay License", "OpenSSL or SSLeay licence text"),
    (r"advertising materials mentioning", "BSD advertising clause"),
    (r"GNU GENERAL PUBLIC LICENSE\s+Version 2", "GPL-2.0 text"),
    (r"GNU LESSER GENERAL PUBLIC LICENSE|GNU LIBRARY GENERAL PUBLIC LICENSE", "LGPL text"),
    (r"GNU AFFERO GENERAL PUBLIC LICENSE\s+Version", "AGPL text"),
    (r"Server Side Public License|Business Source License|Commons Clause", "non-free licence text"),
]


def audit_report(entries) -> tuple[str, bool]:
    lines = []
    third = {k: e for k, e in entries.items() if not e["ours"]}
    ours = sorted(f"{k[0]} {k[1]}" for k, e in entries.items() if e["ours"])
    lines.append("Crates linked into `sgd_app` (normal dependencies; proc macros and build scripts are not linked):")
    for label in TARGETS:
        n = sum(1 for e in third.values() if label in e["platforms"])
        lines.append(f"  {label:8} {n} third-party crates")
    lines.append(f"  distinct third-party crate versions in any build: {len(third)}")
    lines.append(f"  the project's own crates ({len(ours)}): " + ", ".join(ours))
    lines.append("")
    counts: dict[str, int] = {}
    for e in third.values():
        key = " + ".join(sorted(set(e["elected"]))) or "(none)"
        counts[key] = counts.get(key, 0) + 1
    lines.append("By licence used (after choosing one option of every OR):")
    for key, n in sorted(counts.items(), key=lambda kv: (-kv[1], kv[0])):
        lines.append(f"  {n:4}  {key}")
    lines.append("")
    declared: dict[str, int] = {}
    for e in third.values():
        declared[e["declared"] or "(none)"] = declared.get(e["declared"] or "(none)", 0) + 1
    lines.append("By licence expression as declared in Cargo.toml:")
    for key, n in sorted(declared.items(), key=lambda kv: (-kv[1], kv[0])):
        lines.append(f"  {n:4}  {key}")
    lines.append("")
    problems = [(k, e) for k, e in sorted(entries.items()) if e["problems"]]
    lines.append(f"Problems: {len(problems)}")
    for (name, version), e in problems:
        lines.append(f"  {name} {version} [{e['expr'] or 'no expression'}]: " + "; ".join(e["problems"]))
    lines.append("")
    strong = [(k, e) for k, e in sorted(third.items())
              if any(i.split(" ")[0].startswith(("GPL", "LGPL", "AGPL", "MPL")) for i in e["elected"])]
    lines.append(f"Copyleft among the third-party crates, after election ({len(strong)}):")
    for (name, version), e in strong:
        lines.append(f"  {name} {version}: {' + '.join(e['elected'])}   (declared: {e['declared']}; "
                     f"{source_label(e['pkg'])})")
    lines.append("")
    chosen = [(k, e) for k, e in sorted(third.items()) if len(set(e["elected"])) and
              e["declared"] and e["declared"] != " + ".join(e["elected"]) and "OR" in e["declared"].upper().replace("/", " OR ")]
    lines.append(f"Crates where an OR was resolved: {len(chosen)}; options dropped for a licence problem:")
    for (name, version), e in chosen:
        dropped = [t for t in re.findall(r"[A-Za-z0-9.\-+]+", e["declared"])
                   if t in INCOMPATIBLE or t.startswith("GPL-2.0")]
        if dropped:
            lines.append(f"  {name} {version}: {e['declared']}  =>  {' + '.join(e['elected'])}")
    lines.append("")
    vend = [(k, e) for k, e in sorted(third.items()) if e["vendored"]]
    lines.append(f"Licence files of vendored code below the crates' own folders: {len(vend)} crates")
    for (name, version), e in vend:
        names = sorted({f.relative_to(crate_folder(e['pkg'])).as_posix() for f in e["vendored"]})
        lines.append(f"  {name} {version}: " + ", ".join(names))
    lines.append("")
    templated = sorted(f"{k[0]} {k[1]}" for k, e in third.items() if e["template"])
    lines.append(f"Crates that ship no licence file; the bundle uses the standard text ({len(templated)}):")
    lines.append("  " + ", ".join(templated))
    lines.append("")
    texts, users, labels = gather(entries)
    review = []
    for h, text in texts.items():
        for pattern, what in REVIEW_PATTERNS:
            if re.search(pattern, text):
                review.append(f"  {what}: {labels[h]} (used by {', '.join(users[h][:4])}{' ...' if len(users[h]) > 4 else ''})")
    lines.append(f"Texts that mention a licence to think about ({len(review)}); the reviewed decisions are in the script:")
    lines.extend(sorted(review))
    lines.append("")
    lines.append("Reviewed decisions:")
    lines.extend(f"  {note}" for note in REVIEWED)
    return "\n".join(lines) + "\n", not problems


# --- The bundle --------------------------------------------------------------------------------------------------------


def bundle_text(entries) -> str:
    texts, users, labels = gather(entries)
    third = {k: e for k, e in entries.items() if not e["ours"]}
    # Order the texts by the first user's name, then hash: stable and readable.
    order = sorted(texts, key=lambda h: (users[h][0].lower(), h))

    out = []
    out.append("Simple Git Desktop: licences of the third-party components of the Rust edition")
    out.append("=" * 78)
    out.append("")
    out.append("Simple Git Desktop is free software under the GNU General Public License, version 3 or later")
    out.append("(see LICENSE). This file lists every component that is linked into or embedded in the release")
    out.append("builds of the Rust edition, the licence it is used under, and then the full texts of the")
    out.append("licences and notices those components carry. THIRD-PARTY-NOTICES.md summarizes the main ones.")
    out.append("This file is generated by tools/gpui/licences.py from Cargo.lock and the crates' own licence")
    out.append("files: do not edit it.")
    out.append("")
    out.append("Part 1: components that are not crates, and source code")
    out.append("-" * 78)
    out.append("")
    for title, licence, why, files in EXTRA_COMPONENTS:
        out.append(f"* {title}: {licence}; {why}.")
    out.append("* libgit2, compiled into the app by the git2 crate (feature vendored-libgit2): GPL-2.0 with the")
    out.append("  libgit2 linking exception, plus the licences of the libraries it bundles. Its text is in part 3,")
    out.append("  under libgit2-sys. The app builds libgit2 from third_party/libgit2-sys in the source repository: the")
    out.append("  published libgit2-sys release with small changes to fifty-eight files of libgit2 (sysdir.c: no look-up of a")
    out.append("  Git installation; transports/winhttp.c, transports/http.c and util/net.c: redirects, sign-ins, certificates and")
    out.append("  timeouts;")
    out.append("  config.c and config_file.c: no crash on a setting without a value; transports/credential.c, ssh_libssh2.c and")
    out.append("  include/git2/credential.h: the SSH agent's key that a public key file names; attr.c: no path resolution for every")
    out.append("  attribute lookup; diff_generate.c: a status or diff does not write the index; repository.c: the longest")
    out.append("  repository folder on Windows as in 1.9; posix.c, posix.h, filebuf.c, odb_loose.c, indexer.c, refdb_fs.c and index.c: the app says which files are flushed to the disk; posix.c, posix.h, filebuf.c and deps/reftable/system.c: a lock name that macOS kept and nobody holds stops no write; tree.c: an index with a file and a folder of one name is not written as a tree; pack-objects.c, pack-objects.h, pack.c, pack.h, odb.c, odb.h and odb_pack.c: a push can be cancelled while its pack is made, what a pack has already goes out as it is, checked first, and the rest is made by several threads, and the bases of deltas that were used last are kept, each tree is read once for the list of its objects, loose objects are read by several threads at the same time, the ids of the tags are read once for the order of a pack, a push to a folder works out its deltas on several threads, as a fetch does, what lies whole in a pack is not compared with its other objects again, what the other side has from the parents of the pushed commits is not sent again, a cancel ends the work on a large object halfway, a push reads the folders that it changes, not all that the other side has, and of commits that the other side has it reads the newest and those the push goes on from; deps/reftable/reftable-system.h, reftable-stack.h, stack.c, system.c and writer.c, include/git2/sys/refdb_backend.h and")
    out.append("  refdb_reftable.c: a store of references that cannot be read is an error, not an empty one,")
    out.append("  time zones and name patterns are read as Git does, a written reflog keeps the store's order, several references are written at once, a refused write leaves no lock and a table is flushed with its end; sortedcache.c, refdb_fs.c and index.c: a file that could not be read is read again; refdb.c, refdb.h, refdb_fs.c and transaction.c: a reflog that exists always gets its line; util/win32/posix_w32.c: Git can replace a file that is just being read; streams/socket.c: a small request is sent at once; revwalk.c: a fetch sorts the commits it tells the server about once, and hidden commits are read once and not searched again for each of them; push.c: a tag whose commit is listed next is not followed; index.c: an extension libgit2 does not know is not written back; config_file.c, config_snapshot.c and config_list.c: a pass over the settings and a snapshot do not copy them;")
    out.append("  transports/httpclient.c and httpclient.h: no crash on a challenge that refuses nothing, http through a proxy,")
    out.append("  a closed connection is opened again; streams/openssl.c and stream.h: a timeout over TLS is one; merge_file.c and include/git2/merge.h: the histogram diff for merges, and an empty file's label);")
    out.append("  the changed source is")
    out.append("  that folder, and its README has the diffs.")
    out.append("* git2 (MIT OR Apache-2.0), the Rust binding of libgit2: the published 0.22.0 with changes to six source")
    out.append("  files (remote.rs, remote_callbacks.rs, repo.rs: text from a server that is not UTF-8 no longer ends the")
    out.append("  program; util.rs: nor does a file name that is not UTF-8 in a checkout callback; cred.rs: the SSH agent's key that a public key file names; merge.rs: the histogram diff for merges). The changed source is third_party/git2, and its PATCHED.md lists the changes; its licence files")
    out.append("  are unchanged.")
    out.append("* Other C and assembly code compiled by -sys crates (zlib, FreeType, the tree-sitter runtime,")
    out.append("  BoringSSL code in ring): covered by the licence files of those crates, in part 3.")
    out.append("")
    out.append(f"The source code of this program is at {PROJECT_PAGE} (every release has a tag) and")
    out.append("in the source archive of each release. The crates below are on https://crates.io, and the crates from git")
    out.append("repositories are named with their commit in part 2. The components under a copyleft licence (GPL,")
    out.append("MPL) are used unmodified; their source code is available at:")
    out.append("")
    for (name, version), e in sorted(third.items()):
        if any(i.startswith(("MPL", "LGPL", "GPL", "AGPL")) for i in e["elected"]):
            where = source_label(e["pkg"])
            where = where if where != "crates.io" else (e["pkg"].get("repository") or f"https://crates.io/crates/{name}")
            out.append(f"  {name} {version} ({' + '.join(e['elected'])}): {where}")
    out.append("")
    out.append("Part 2: crates")
    out.append("-" * 78)
    out.append("")
    out.append("name version: licence declared in Cargo.toml  =>  licence it is used under (when there is a choice)")
    out.append("[platforms] if the crate is not in the builds for all of Windows, macOS and Linux; [source] if it")
    out.append("is not from crates.io. The texts are in part 3, under the crate's name.")
    out.append("")
    for (name, version), e in sorted(third.items()):
        plat = "" if len(e["platforms"]) == len(TARGETS) else "  [" + ", ".join(sorted(e["platforms"])) + " only]"
        used = " + ".join(e["elected"])
        decl = e["expr"] or "(none)"
        src = source_label(e["pkg"])
        src = "" if src == "crates.io" else f"  [source: {src}]"
        note = f"  ({VENDORED_NOTES[name]})" if name in VENDORED_NOTES else ""
        out.append(f"{name} {version}: {decl}" + ("" if used == decl else f"  =>  {used}") + note + plat + src)
    out.append("")
    out.append("Part 3: licence and notice texts")
    out.append("-" * 78)
    out.append("")
    out.append("Each text is printed once, followed by the components whose licence files contain it.")
    out.append("")
    for h in order:
        out.append("=" * 78)
        out.append("Used by: " + ", ".join(users[h]))
        out.append("File: " + labels[h])
        out.append("=" * 78)
        out.append("")
        out.append(texts[h].rstrip("\n"))
        out.append("")
    return "\n".join(out) + "\n"


# --- Commands -------------------------------------------------------------------------------------------------------------


def package_files() -> list[tuple[str, Path]]:
    """What every package's licence folder holds: (name in the folder, source in the repository)."""
    return [
        ("LICENSE", REPO / "LICENSE"),
        ("NOTICE", REPO / "NOTICE"),
        ("THIRD-PARTY-NOTICES.md", REPO / "THIRD-PARTY-NOTICES.md"),
        ("THIRD-PARTY-LICENSES.txt", BUNDLE),
        ("Inter-OFL.txt", REPO / "crates/sgd_app/assets/fonts/Inter-OFL.txt"),
        ("JetBrainsMono-OFL.txt", REPO / "crates/sgd_app/assets/fonts/JetBrainsMono-OFL.txt"),
        ("Lucide-LICENSE.txt", REPO / "design/LUCIDE-LICENSE.txt"),
    ]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("audit")
    sub.add_parser("generate")
    sub.add_parser("check")
    stage = sub.add_parser("stage")
    stage.add_argument("folder")
    args = parser.parse_args()

    if args.command == "stage":
        folder = Path(args.folder)
        folder.mkdir(parents=True, exist_ok=True)
        for name, source in package_files():
            if not source.is_file():
                sys.exit(f"{source} is missing; run `python tools/gpui/licences.py generate`")
            shutil.copyfile(source, folder / name)
        print(f"licences staged in {folder}")
        return 0

    entries = analyse(collect())
    if args.command == "audit":
        report, clean = audit_report(entries)
        sys.stdout.write(report)
        return 0 if clean else 1
    _, clean = audit_report(entries)
    if not clean:
        sys.stderr.write("The audit found problems; run `audit` and decide them first.\n")
        return 1
    text = bundle_text(entries)
    if args.command == "generate":
        BUNDLE.parent.mkdir(parents=True, exist_ok=True)
        BUNDLE.write_bytes(text.encode("utf-8"))
        print(f"wrote {BUNDLE.relative_to(REPO)} ({len(text.encode()) // 1024} KiB, {sum(1 for e in entries.values() if not e['ours'])} third-party crates)")
        return 0
    if args.command == "check":
        current = BUNDLE.read_bytes().decode("utf-8") if BUNDLE.is_file() else ""
        if current != text:
            sys.stderr.write("licenses/THIRD-PARTY-LICENSES.txt is out of date: "
                             "run `python tools/gpui/licences.py generate` and commit it.\n")
            return 1
        print("licence bundle is current")
        return 0
    return 2


if __name__ == "__main__":
    sys.exit(main())
