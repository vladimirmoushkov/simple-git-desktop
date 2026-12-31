"""Another ordinary program, with that program's own calls: the files of a folder are deleted and written again.

  by_python.py -C <folder> <so many files>
"""
import os
import sys
import time

from common import path_of


def rewrite(paths):
    """ms"""
    begun = time.perf_counter()
    for number, path in enumerate(paths):
        os.unlink(path)
        with open(path, "w", newline="") as file:
            file.write(f"file {number} {begun}: the quick brown fox jumps over the lazy dog\n" * 8)
    return (time.perf_counter() - begun) * 1000


if __name__ == "__main__":
    rewrite([os.path.join(sys.argv[2], path_of(number)) for number in range(int(sys.argv[3]))])
