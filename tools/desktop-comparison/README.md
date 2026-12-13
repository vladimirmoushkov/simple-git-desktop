# Comparing packaged Windows clients

Run **Desktop benchmarks** from Actions on a hosted Windows runner. The workflow is manual.
Use the default for the three-client comparison, or select one fixture. Each fixture uses one VM.
Choose **release** for the separate six-series comparison between 0.34.3 and RC1 on one VM.
It alternates the order of the two builds each round, using 20 pairs for each series on the
medium and changed-file fixtures and 10 on the large fixture. The app supplies all frame
events and records private memory when usable and at the end of each run.

## Three-client comparison
The only artifact is `samples.json`. It doesn't include the fixture, app profiles or screenshots.

- `medium` opens the first diff and enters History, then separately refreshes an unchanged checkout
  five times with F5 in the two Simple Git Desktop builds.
- `changes` opens the same eleven tracked, unstaged files in order.
- `large` opens a small edit in a repository with one million commits, then selects the commit
  that rewrites a 30,000-line file. A large-diff prompt and actual rows are separate events.

The job checks the downloaded packages against the SHA-256 values in `prepare.ps1`. Each process
runs on a private desktop created by `SimpleGit.Bench` with its own job object. No GitHub account is
needed. The driver uses a disposable, offline GitHub Desktop profile and its local Electron debugging
interface. Only use it on a fresh hosted machine.

The driver discards round zero and rotates launch order across twelve measured rounds.
`startup` measures process launch to the first diff. For GitHub Desktop the driver observes the
first matching document rows, records the next animation frame and then a task posted from it.
The `already` flag identifies rows that were present when observation started. Simple Git Desktop
uses its own frame events. The two signals approximate what a user would see, with different
instrumentation overhead. Neither measures pixels on a physical monitor.

Times are milliseconds. Memory is process private bytes in MiB, sampled about 500 ms after the
first diff. The sum includes GitHub Desktop renderer and utility processes. It excludes Git
subprocesses for all three clients. The summary field `cpu` measures other CPU activity, and
`closed` distinguishes a normal exit from cleanup by the job object after measurements.
