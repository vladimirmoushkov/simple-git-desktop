"""Run the six Windows comparisons of the candidate with one baseline, keeping the trace files on the disposable VM.

BASELINE is "stable" (0.34.3) or "rc1"; A is the baseline, B the candidate.
"""

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

SERIES = (
    ("cold-medium", "cold-launch", "medium", 20),
    ("cold-large", "cold-launch", "large", 10),
    ("history-medium", "history", "medium", 20),
    ("select-changes", "select-file", "changes", 20),
    ("refresh-medium", "refresh", "medium", 20),
    ("largediff-large", "large-diff", "large", 10),
)


def read(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def snapshot(folder, pairs):
    """Export timing samples, memory and load only. Exclude local paths and Git command lines."""
    results = read(folder / "results.json")
    runs = results["runsDetail"]
    if len(runs) != pairs or not (results["privateDesktop"] and results["interleaved"]):
        raise ValueError(f"Unexpected run count or execution mode in {folder.name}")
    frames = []
    for trial in runs:
        n = trial["run"]
        if not trial["ended"] or trial["errors"] or trial["timeouts"]:
            raise ValueError(f"Failed run {n} of {folder.name}")
        trace = folder / f"run-{n:02}" / "trace.jsonl"
        with trace.open(encoding="utf-8-sig") as stream:
            for event in map(json.loads, stream):
                if event["ev"] == "frame" and event.get("phase") == "idle-raf":
                    frames.append([n, event["median"]])

    return {
        "sha256": results["target"]["sha256"],
        "machine": {k: results["machine"][k] for k in ("os", "cpu", "logicalProcessors", "git", "memoryGb")},
        "samples": {
            item["name"]: item["samples"]
            for item in results["milestones"]
            if "@commit" not in item["name"] and item["n"]
        },
        "privateMiB": {phase: results["memory"][phase]["privateMb"] for phase in ("usable", "end")},
        "otherCpu": [trial["otherLoadPercent"] for trial in runs],
        "idleFrameMs": frames,
    }


def main():
    if os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted" or sys.platform != "win32":
        raise SystemExit("Use the disposable Windows benchmark job")
    temp = Path(os.environ["RUNNER_TEMP"])
    bench = temp / "bench/simplegit-bench.exe"
    root = temp / "trials"
    if shutil.disk_usage(root).free < 5 * 1024**3:
        raise SystemExit("Insufficient space for fixtures")
    for tier in ("medium", "large"):
        subprocess.run([bench, "fixture", "--tier", tier, "--out", root / tier], check=True)
    subprocess.run([sys.executable, "-I", "tools/gpui/new_changes_fixture.py", root / "changes"], check=True)
    home = root / "home"
    home.mkdir()
    shutil.copyfile(root / "changes/gitconfig", home / ".gitconfig")
    baseline = os.environ["BASELINE"]
    labels = {
        "stable": "0.34.3",
        "rc1": "1.0 RC1",
        "candidate": (root / "candidate-label.txt").read_text(encoding="utf-8-sig"),
    }
    a, b = [(root / f"{name}.txt").read_text(encoding="utf-8-sig") for name in (baseline, "candidate")]

    source = (root / "candidate-source.txt").read_text(encoding="utf-8-sig")
    report = {"builds": {"A": labels[baseline], "B": labels["candidate"], "candidate": source}}
    for series, scenario, tier, pairs in SERIES:
        folder = root / series
        logs = root / f"{series}-logs"
        logs.mkdir()
        # The same parameters as the installed Windows comparison.
        args = [
            bench,
            "run",
            "--target",
            a,
            "--hook",
            "none",
            "--label",
            labels[baseline],
            "--target-b",
            b,
            "--hook-b",
            "none",
            "--label-b",
            labels["candidate"],
            "--abba",
            "--scenario",
            scenario,
            "--repo",
            root / tier / "repo",
            "--timeout",
            "600",
            "--env",
            f"HOME={home}",
            "--env",
            "SIMPLE_GIT_DESKTOP_COMPOSITION=redirection",
            "--env",
            f"SGD_LOG={logs}",
            "--max-load",
            "60",
            "--max-wait",
            "900",
        ]
        if scenario == "refresh":
            args.extend(["--set", "repeat=5"])
        print(series, pairs, "pairs")
        for count, destination in [(1, root / f"{series}-warmup"), (pairs, folder)]:
            subprocess.run(
                [*args, "--runs", str(count), "--out", destination], stdout=subprocess.DEVNULL, check=True
            )
        for side in ("A", "B"):
            subprocess.run([bench, "analyze", folder / side], stdout=subprocess.DEVNULL, check=True)
        subprocess.run(
            [
                bench,
                "compare",
                folder / "A/results.json",
                folder / "B/results.json",
                "--out",
                folder / "compare.md",
            ],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        report[series] = {side: snapshot(folder / side, pairs) for side in ("A", "B")}
        (root / "samples.json").write_text(json.dumps(report), encoding="utf-8")


if __name__ == "__main__":
    main()
