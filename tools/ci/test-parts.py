#!/usr/bin/env python3
"""The test programs of the workspace, in parts that .github/workflows/rust.yml runs side by side.

  test-parts.py check <workflow>    every test program is in exactly one part of each system of the workflow's matrix
  test-parts.py run <part> <log> <tests|network>
                                    build and run a part's network programs, or all its others (two steps, so that
                                    each has its own time limit); the log gets each line with the seconds since the
                                    start
  test-parts.py report <log>        failed tests, what was cut off, and the 20 slowest programs, also of a cut-off run

A part is `all`, `rest` (every package but sgd_core) or `core-<k>/<n>` (the k-th of n shares of sgd_core). The list
of programs comes from `cargo metadata`, so a new one lands in a part by itself.
"""
import json
import os
import re
import shutil
import subprocess
import sys
import time

CORE = "sgd_core"
PROFILE = ["--locked", "--profile", "dev-opt"]

# The programs that use the fixture servers: run by the network step, with SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1 and one
# test at a time (the servers use ports and the files of one folder). A program that asks for that variable and is not
# here passes without having tested anything.
NETWORK = {
    "native_transport", "native_g2", "native_recheck", "native_nonutf8",
    "native_redirect_crash", "native_savesignin", "native_submodule_net", "native_refnames", "native_http_proxy",
    "native_http_settings", "native_http_retries", "native_first_https", "native_shallow",
    "native_slow_server", "native_silent_server", "native_cancel_waits", "native_server_at_work",
    "native_push_connection", "native_deep_folders_net", "native_installer_settings", "native_tls_versions", "native_certificate_names",
    "native_clone_sign_in", "native_closed_connection", "native_push_end", "native_next_address",
    "native_clone_routes",  # (measurements but for one test)
    "native_pack_storing",  # (builds empty on Windows)
    "native_ssh_questions_windows",  # (builds empty elsewhere)
    "native_ssh_behaviour", "native_ssh_program",  # (both build empty on Windows: their stand-ins are sh scripts)
}
# Cancel against a server that says nothing, and a server at work. Not yet on Windows: http and https go through WinHTTP
# there. Until then Windows runs these without the variable, and they test nothing on it; `check` says so every time.
NOT_ON_WINDOWS = set()
if os.name != "nt":
    NETWORK |= NOT_ON_WINDOWS
# Ask for the variable too, but hold measurements only, every test of them `#[ignore]`: run by hand.
MEASUREMENTS = {
    "https_transfer_speed", "native_clone_bench", "native_network_costs", "native_pull_bench", "native_reference_costs",
}
# What a test program says when it asks for that variable.
GATED = re.compile(r"gated!\(|(?:harness|https_server)::enabled\(")

# Seconds on the Windows runner, for the programs that take long, to make shares of about the same length. A program
# that is not here counts as DEFAULT_SECONDS. Wrong figures cost time only: no program is left out by them.
SECONDS = {
    CORE: 1242, "native_merge_bases": 2029, "native_local_writes": 1528, "native_staging": 1378,
    "native_merge_attributes": 730, "sha256_write_guard": 675, "native_pack_reuse": 642, "native_sparse_switch": 602,
    "native_fetch_unchanged": 465, "native_filters": 464, "native_shared_objects": 454, "native_abort": 432,
    "native_sha256_reads": 423, "native_discard": 400, "native_used_in_capitals": 344, "native_stash_push": 341,
    "native_shallow": 330, "native_push_connection": 324, "native_submodule_remove": 320, "native_pack_threads": 318,
    "native_deep_folders": 311, "native_tracking_behaviour": 294, "native_bare_patches": 261,
    "native_wrong_tree_cache": 258, "native_submodules": 255, "native_merge_algorithm": 254,
    "native_stash_submodule": 248, "native_submodule_active": 225, "native_conflict_attrs": 221,
    "native_commit_objects": 209, "native_submodule_recurse": 209, "native_merge_cases": 205, "native_refresh": 205,
    "native_hook_files": 199, "native_junk_git": 194, "native_messages_without_passwords": 193,
    "native_merge_settings": 189, "native_stash_conflict_parity": 185, "native_lfs_push": 172,
    "native_gitmodules_paths": 170, "native_configured_hooks": 166, "native_sha256_writes": 166,
    "native_transport": 161, "native_file_to_submodule": 157, "native_write_safety": 148, "native_lfs_download": 142,
    "native_many_files": 142, "native_pick_settings": 134, "native_merge_generated": 130,
    "native_settings_as_git": 130, "native_abort_table": 129, "native_clone_sign_in": 129,
    "native_sheet_submodule_url": 124, "native_held_references": 123, "native_status_wave2": 121,
    "native_commit_walks": 120, "native_gitmodules_entries": 120, "native_lfs_upload": 116,
    "native_lfs_conflicts": 114, "native_pull_random": 114, "native_reflog_subject": 113, "native_push_sent": 112,
    "native_conflict_side": 111, "native_fetch_hooks": 110, "native_push_settings": 110, "native_pick_message": 108,
    "native_kept_commits": 105, "native_submodule_content": 104, "native_clone_writer": 101,
    "native_broken_loose": 100, "native_deep_folders_net": 96, "native_other_capitals": 94, "native_slow_server": 92,
    "native_folder_spellings": 88, "native_silent_server": 86, "branch_compare": 85, "native_history_dates": 85,
    "native_push_into_folder": 85, "native_unreadable_text": 84, "native_fetch_rules_generated": 83,
    "native_http_retries": 83, "native_cache_tree": 81, "native_flush_rules": 81, "native_stash_staged_state": 81,
    "native_fetch_prune": 80, "native_held_clone": 80, "native_settings_meanwhile": 80, "native_sheet_trailers": 80,
    "native_fetch_respelled": 78, "native_rename_scores": 78, "native_http_settings": 77,
    "native_fetch_differences": 74, "native_tls_versions": 74, "native_cut_history": 73, "native_damaged_source": 73,
    "native_installer_settings": 73, "native_push_end": 71, "native_pull": 70, "native_held_files": 68,
    "native_whole_history": 68, "native_status_g2": 67, "native_stopped_switch": 66, "native_branch_respelled": 63,
    "native_picks": 63, "native_pack_checks": 60, "native_proof_prelook": 59, "native_closed_connection": 58,
    "native_patterns": 58, "native_commit_files_tree": 54, "native_configured_hooks_run": 54,
    "native_one_rule_reader": 53, "native_relative_worktrees": 52, "native_stash_round3": 52, "native_comparison": 50,
    "native_opened_again": 50, "native_safe_directory": 50, "native_lfs_switch": 49, "native_file_history": 48,
    "native_server_at_work": 47, "native_worktree_add": 46, "patch_equivalence": 46,
    "native_unreadable_references": 45, "native_lfs_stash": 44, "native_settings_without_value": 40,
    "native_blame": 39, "native_clone_random": 39, "native_move_objects": 39, "native_borrowed_objects": 38,
    "native_sheet_identity": 38, "native_cancel_waits": 37, "native_submodule_folder": 37,
    "native_worktree_remove": 37, "native_accented_capitals": 35, "native_first_https": 35, "native_kept_modules": 35,
    "native_push_worktrees": 35, "native_large_contents": 34, "native_sparse_rules": 34, "network_native": 34,
    "submodules": 33, "native_typed_names": 31, "native_write_generated": 31, "native_integrate_racy": 30,
    "native_reflog_setting": 30, "native_staging_objects": 29, "native_folder_list": 27, "native_g2": 27,
    "native_partial_clone": 27, "native_packed_order": 26, "native_status_ignore": 26, "native_config_generated": 25,
    "native_pushed_commits": 25, "native_submodule_line_ends": 25,
}
DEFAULT_SECONDS = 10


def units():
    """(package, kind, name) of everything `cargo test --workspace` runs."""
    out = subprocess.check_output(["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"])
    found = []
    for package in json.loads(out)["packages"]:
        for target in package["targets"]:
            kind = target["kind"][0]
            kind = "lib" if kind in ("lib", "rlib", "proc-macro") else kind
            if kind == "custom-build":
                continue
            if target.get("test"):
                if target.get("required-features"):
                    sys.exit(f"test-parts: {target['name']} needs features: teach this script to pass them")
                found.append((package["name"], kind, target["name"]))
            if target.get("doctest"):
                found.append((package["name"], "doc", target["name"]))
    if sum(1 for u in found if u[0] == CORE and u[1] == "test") < 100:
        sys.exit("test-parts: cargo listed fewer than 100 test programs of sgd_core")
    return sorted(found)


def members(part, everything):
    """The units of a part."""
    core = [u for u in everything if u[0] == CORE]
    rest = [u for u in everything if u[0] != CORE]
    if part == "all":
        return core + rest
    if part == "rest":
        return rest
    match = re.fullmatch(r"core-(\d+)/(\d+)", part)
    if not match or not 1 <= int(match[1]) <= int(match[2]):
        sys.exit(f"test-parts: no such part: {part}")
    shares = [[] for _ in range(int(match[2]))]
    loads = [0] * len(shares)
    # the longest first, each to the share that has least so far
    weight = lambda u: SECONDS.get(u[2], DEFAULT_SECONDS) if u[1] != "doc" else DEFAULT_SECONDS
    for unit in sorted(core, key=lambda u: (-weight(u), u)):
        least = loads.index(min(loads))
        shares[least].append(unit)
        loads[least] += weight(unit)
    return shares[int(match[1]) - 1]


def text_of(name):
    tests = os.path.join(os.path.dirname(__file__), "..", "..", "crates", CORE, "tests")
    for path in (os.path.join(tests, f"{name}.rs"), os.path.join(tests, name, "main.rs")):
        if os.path.isfile(path):
            with open(path, encoding="utf-8") as text:
                return text.read()
    return ""


def asks_for_the_fixture_servers(name):
    return GATED.search(text_of(name)) is not None


def tests_that_nobody_runs(name):
    """The tests of a program of MEASUREMENTS that are not `#[ignore]`: no step sets the variable for them."""
    found = []
    for test in text_of(name).split("#[test]\n")[1:]:
        attributes, _, rest = test.partition("fn ")
        if "#[ignore" not in attributes:
            found.append(re.match(r"\w+", rest)[0])
    return found


def check(workflow):
    everything = units()
    systems = {}
    with open(workflow, encoding="utf-8") as text:
        for os_name, part in re.findall(r"\{ *os: *([\w.-]+),[^}]*?part: *'?([\w/-]+)'?", text.read()):
            systems.setdefault(os_name, []).append(part)
    if not systems:
        sys.exit(f"test-parts: no `{{ os: ..., part: ... }}` entry in {workflow}")
    bad = False
    for package, kind, name in everything:
        if package == CORE and kind == "test" and name not in NETWORK | NOT_ON_WINDOWS | MEASUREMENTS:
            if asks_for_the_fixture_servers(name):
                bad = True
                print(f"{name}: its tests return at once without SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1, and it is in no "
                      "list of test-parts.py: add it to NETWORK")
        for test in tests_that_nobody_runs(name) if package == CORE and name in MEASUREMENTS else []:
            bad = True
            print(f"{name}: {test} is no measurement (`#[ignore]`), and passes without having tested anything: move "
                  "the program to NETWORK of test-parts.py")
    for os_name, parts in sorted(systems.items()):
        tested = [p for p in parts if p != "lint"]
        count = {u: 0 for u in everything}
        for part in tested:
            for unit in members(part, everything):
                count[unit] += 1
        for unit, times in sorted(count.items()):
            if times != 1:
                bad = True
                print(f"{os_name}: {' '.join(unit)} is in {times} parts")
        print(f"{os_name}: {len(everything)} programs in {len(tested)} part(s): {', '.join(tested)}")
        if os_name.startswith("windows"):
            print(f"{os_name}: NOT YET run with the fixture servers: {', '.join(sorted(NOT_ON_WINDOWS))}")
    sys.exit(1 if bad else 0)


def invocations(part, group):
    """(what, cargo arguments, extra environment) of one of the two steps of a part."""
    mine = members(part, units())
    core = [u for u in mine if u[0] == CORE]
    calls = []
    if core:
        calls.append(("examples", ["build", "-p", CORE, *PROFILE, "--examples"], {}))
        tests = [u[2] for u in core if u[1] == "test"]
        plain = [f"--test={name}" for name in tests if name not in NETWORK]
        plain += ["--lib"] if any(u[1] == "lib" for u in core) else []
        plain += [f"--bin={u[2]}" for u in core if u[1] == "bin"]
        if plain:
            calls.append(("tests", ["test", "-p", CORE, *PROFILE, "--no-fail-fast", *plain], {}))
        network = [f"--test={name}" for name in tests if name in NETWORK]
        if network:
            env = {"SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS": "1"}
            if os.environ.get("SGD_CI_TRANSPORT_PYTHON"):
                env["SGD_TEST_PYTHON"] = os.environ["SGD_CI_TRANSPORT_PYTHON"]
            if os.name == "nt":
                # openssl and ssh-keygen: the harness looks them up on PATH and fails loudly when they are missing
                env["PATH"] = os.environ["PATH"] + os.pathsep + r"C:\Program Files\Git\usr\bin"
                for tool in ("openssl", "ssh-keygen", "python"):
                    print(f"{tool}: {shutil.which(tool, path=env['PATH'])}")
            args = ["test", "-p", CORE, *PROFILE, "--no-fail-fast", *network, "--", "--test-threads=1"]
            calls.append(("network tests", args, env))
        if any(u[1] == "doc" for u in core):
            calls.append(("doc tests", ["test", "-p", CORE, *PROFILE, "--no-fail-fast", "--doc"], {}))
    if any(u[0] != CORE for u in mine):
        args = ["test", "--workspace", "--exclude", CORE, *PROFILE, "--no-fail-fast"]
        calls.append(("other packages", args, {}))
    calls = [call for call in calls if (call[0] == "network tests") == (group == "network")]
    return calls, mine


# What a test writes when it returns at once because SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS is not set.
NOT_RUN = r"NOT RUN: (\S+) \(network tests are off\)"


def run(part, log_path, group):
    calls, mine = invocations(part, group)
    start = time.monotonic()
    failed, not_run = [], []
    with open(log_path, "wb") as log:
        def keep(line):
            log.write(b"%.1f " % (time.monotonic() - start) + line)
            log.flush()

        keep(f"#plan {len(mine)} programs in part {part}, the {group} step\n".encode())
        for what, args, extra in calls:
            line = f"#call {what}: cargo {' '.join(args)}\n".encode()
            keep(line)
            sys.stdout.buffer.write(line)
            sys.stdout.flush()
            # one pipe for both streams keeps cargo's "Running" lines in front of what the program prints
            child = subprocess.Popen(["cargo", *args], stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                     env={**os.environ, **extra})
            network_on = {**os.environ, **extra}.get("SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS") == "1"
            for line in child.stdout:
                if network_on and (gated := re.search(NOT_RUN.encode(), line)):
                    not_run.append(gated[1].decode(errors="replace"))
                sys.stdout.buffer.write(line)
                sys.stdout.flush()
                keep(line)
            if child.wait() != 0:
                failed.append(what)
                keep(f"#failed {what}\n".encode())
        keep(b"#end\n")
    if not_run:
        failed.append(f"{len(not_run)} tests said NOT RUN with the network tests on, such as {not_run[0]}")
    if failed:
        sys.exit(f"test-parts: failed: {', '.join(failed)}")


def report(log_path):
    programs, failed, slow_tests, errors, not_run = [], [], [], [], []
    plan, ended, call = "", False, ""
    # A runner reads the two streams apart, so a result can follow the next program's "Running" line: the programs
    # without a result wait in the order they started.
    waiting = []
    last = previous = 0.0
    with open(log_path, encoding="utf-8", errors="replace") as log:
        for raw in log:
            stamp, _, line = raw.rstrip("\r\n").partition(" ")
            last = float(stamp)
            line = re.sub(r"\x1b\[[0-9;]*m", "", line)
            # a test that returned at once because a variable is not set; its "test ... ok" counts it as passed
            if gated := re.search(NOT_RUN, line):
                not_run.append(gated[1])
            if line.startswith("#plan "):
                plan = line[6:]
            elif line.startswith("#call "):
                call = line[6:].split(":")[0]
                waiting.clear()
            elif line == "#end":
                ended = True
            elif match := re.match(r"\s*(?:Running (?:unittests )?(\S+) \((.*)\)|Doc-tests (\S+))$", line):
                if match[3]:
                    name = f"doc tests of {match[3]}"
                else:
                    name = re.split(r"[\\/]", match[2])[-1].rsplit("-", 1)[0]
                running = {"name": name, "call": call, "start": last, "seconds": None}
                programs.append(running)
                waiting.append(running)
            elif line.startswith("test result: ") and waiting:
                program = waiting.pop(0)
                program["seconds"] = last - max(program["start"], previous)
                previous, slow_tests = last, []
            elif match := re.match(r"test (.+?) \.\.\. FAILED$", line):
                failed.append(f"{waiting[0]['name'] if waiting else '?'}: {match[1]}")
            elif match := re.match(r"test (.+) has been running for over (\d+) seconds$", line):
                slow_tests.append(match[1])
            elif re.match(r"error(\[\w+\])?:", line):
                errors.append(line)
    out = [f"Part: {plan}. {len(programs)} program runs, {last / 60:.0f} minutes."]
    if not ended:
        out.append("CUT OFF: the run did not reach its end.")
    for program in programs:
        if program["seconds"] is None:
            program["seconds"] = last - max(program["start"], previous)
            out.append(f"No result from {program['name']} ({program['call']}) after {program['seconds']:.0f} s")
            if waiting and program is waiting[0] and slow_tests:
                out.extend(f"  was running: {name}" for name in slow_tests)
    out.append(f"Not run, though counted as passed by cargo: {len(not_run)}")
    out.extend(f"  {name}" for name in sorted(not_run)[:40])
    if len(not_run) > 40:
        out.append(f"  and {len(not_run) - 40} more")
    out.append(f"Failed tests: {len(failed)}")
    out.extend(f"  {name}" for name in failed)
    out.extend(errors[:20])
    out.append("The 20 slowest programs (seconds, the test run without the build):")
    for program in sorted(programs, key=lambda p: -p["seconds"])[:20]:
        out.append(f"  {program['seconds']:7.0f}  {program['name']}")
    text = "\n".join(out) + "\n"
    sys.stdout.buffer.write(text.encode("utf-8"))
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as file:
            file.write(f"```\n{text}```\n")


if __name__ == "__main__":
    command = sys.argv[1] if len(sys.argv) > 1 else ""
    if command == "check" and len(sys.argv) == 3:
        check(sys.argv[2])
    elif command == "run" and len(sys.argv) == 5 and sys.argv[4] in ("tests", "network"):
        run(sys.argv[2], sys.argv[3], sys.argv[4])
    elif command == "report" and len(sys.argv) == 3:
        report(sys.argv[2])
    else:
        sys.exit(__doc__)
