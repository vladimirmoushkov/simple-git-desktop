#!/usr/bin/env python3
"""Probe, not for joining: prints the marks of the cancelled operations, and after each slow one what typeperf said of
the system in the seconds around it.

  cancel-marks.py <typeperf's csv> <marks> ...
"""
import csv
import os
import re
import sys


def seconds(text):
    hours, minutes, rest = text.split(":")
    return int(hours) * 3600 + int(minutes) * 60 + float(rest)


def numbers(path):
    """The names of the columns, and (second of the day, values) of each line."""
    if not os.path.exists(path):
        print(f"no numbers: {path} is not there")
        return [], []
    with open(path, encoding="utf-8", errors="replace", newline="") as file:
        rows = [row for row in csv.reader(file) if row]
    if not rows:
        return [], []
    # \\MACHINE\PhysicalDisk(0 C:)\Avg. Disk sec/Write: without the machine's name
    names = [re.sub(r"^\\\\[^\\]+\\", "", name) for name in rows[0][1:]]
    lines = []
    for row in rows[1:]:
        when = re.search(r"\d+:\d+:\d+(\.\d+)?", row[0])
        if when and len(row) == len(names) + 1:
            lines.append((seconds(when[0]), row[1:]))
    return names, lines


def main():
    names, lines = numbers(sys.argv[1])
    print(f"{len(lines)} lines of numbers")
    for number, name in enumerate(names):
        values = sorted(float(row[number]) for _, row in lines if row[number].strip())
        if values:
            print(f"NUMBERS| column {number}: {name}: median {values[len(values) // 2]:.6g}, longest {values[-1]:.6g}")
    for path in sys.argv[2:]:
        print(f"MARKS| ==== {os.path.basename(path)}")
        with open(path, encoding="utf-8", errors="replace") as file:
            text = file.read().splitlines()
        for number, line in enumerate(text):
            print(line)
            # (a slow row's lines go on until the next row)
            slow = None
            following = text[number + 1] if number + 1 < len(text) else ""
            if re.match(r"MARKS\| {5}", line) and not re.match(r"MARKS\| {5}", following):
                for before in reversed(text[: number + 1]):
                    if slow := re.match(r"MARKS\| SLOW .* after the cancel at (\S+) UTC", before):
                        break
            if slow:
                at = seconds(slow[1])
                for when, row in lines:
                    if at - 2 <= when <= at + 4:
                        said = " ".join(f"{n}={float(v):.4g}" for n, v in enumerate(row) if v.strip())
                        print(f"MARKS|       numbers {when - at:+5.1f} s  {said}")


main()
