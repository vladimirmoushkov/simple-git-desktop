"""write_ways and the folder it writes to, for the scripts beside this one."""
import os
import re
import shutil
import stat
import subprocess
import sys
import time

seeds = iter(range(int(time.time()), 2 ** 62))  # (contents that were never on this disk)


def run(which, folder, files, threads, kind, seed, steps):
    done = subprocess.run([which, folder, str(files), str(threads), kind, str(seed), steps], capture_output=True, text=True)
    assert not done.returncode, (steps, done.stderr[:1000])
    return done.stdout


def times_in(said):
    """ms of all the files, and of each tenth of them"""
    took, tenths = re.match(r"ms=([0-9.]+) tenths=(\S*)", said).groups()
    return float(took), [float(tenth) for tenth in tenths.split(",") if tenth]


def gone(folder):
    def again(function, path, _):
        os.chmod(path, stat.S_IWRITE)
        function(path)
    shutil.rmtree(folder, **{"onexc" if sys.version_info >= (3, 12) else "onerror": again})


def read_folder(folder):
    """ms of one reading of all its files"""
    begun = time.perf_counter()
    for above, _, names in os.walk(folder):
        for name in names:
            with open(os.path.join(above, name), "rb") as file:
                file.read()
    return (time.perf_counter() - begun) * 1000
