#!/usr/bin/env python3
"""Starts the servers a test needs later on, for the harness. It runs before the test process enters its job object, so on
Windows neither these servers nor the Git they run are counted as processes of the test (see `count_launches`).

One JSON line in, one out:
  {"start": [PROGRAM, ARGUMENT...]}  starts it and answers {"pid": N, "line": the first line it prints}
  {"stop": N}                        ends a process started here, waits for it and answers {}
  {"run": [PROGRAM, ARGUMENT...]}    runs it to its end and answers {"status": N}
What is started holds a pipe of this process as its stdin, and ends with it, as this process ends with its own.
"""
import json
import subprocess
import sys

FLAGS = getattr(subprocess, "CREATE_NO_WINDOW", 0)
STARTED = {}


def answer(order):
    if "start" in order:
        child = subprocess.Popen(
            order["start"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            creationflags=FLAGS,
        )
        STARTED[child.pid] = child
        return {"pid": child.pid, "line": child.stdout.readline().decode("utf-8", "replace")}
    if "stop" in order:
        child = STARTED.pop(order["stop"], None)
        if child is not None:
            child.kill()
            child.wait()
        return {}
    done = subprocess.run(order["run"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, creationflags=FLAGS)
    return {"status": done.returncode}


for text in sys.stdin.buffer:
    print(json.dumps(answer(json.loads(text))), flush=True)
