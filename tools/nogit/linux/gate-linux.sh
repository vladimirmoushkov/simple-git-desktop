#!/bin/sh
# The no-Git process gate for Linux (CI side). Runs a program under `strace -f -e trace=execve,execveat`, which sees every
# exec the tree attempts, including the ones that FAIL (a launch the Job object of the Windows gate cannot see), and prints
# PASS or FAIL. Lanes: "real" (the PATH as it is: any exec of git is a failure) and "tripwire" (a tripwire `git` first on
# PATH logs its command line and parent PID, then exits 1).
#
#   gate-linux.sh --app <exe> [--fixture <dir>] [--scenario startup|version|selfcheck:<area>] [--out <dir>]
#                 [--lane both|real|tripwire] [--wrapper "xvfb-run -a"] [--timeout <seconds>] [--allow-exec <name>]...
#   gate-linux.sh --controls      the controls (positive, grandchild, failed launch, negative) with sh, no application
#   gate-linux.sh --parse <log>   print the counts of an existing strace log (used by the self-test)
#
# A lane FAILS on any exec of git (failed ones included), any tripwire line, any OTHER exec of the traced tree (the rule
# of the Windows gate: a child that is not Git is a failure too; list names you accept with --allow-exec), a non-zero exit
# of the program, and, for a traced start-up, a trace without window/usable/end or whose `end` event carries no exit value
# or a non-zero one. A run of a single lane prints GATE PARTIAL, never GATE PASS.
#
# Exit 0 for PASS, 1 for FAIL, 2 for a usage error or a missing tool, 3 for PARTIAL (one lane only, all of it passed). Needs: strace, sh, awk, and (for the application)
# a display (--wrapper "xvfb-run -a") or SIMPLE_GIT_DESKTOP_RENDER=software on a runner without a GPU.
# Linux has no libgit2 system-folder probe for Git (libgit2 reads /etc/gitconfig directly), so there is no marker check.
# The tracee's environment is changed for the launched program only; nothing outside the temporary folder is written.

set -u

mode=run; app=; fixture=; scenario=startup; out=; lane=both; wrapper=; timeout_s=120; parse_log=; allow_exec=
while [ $# -gt 0 ]; do
  case $1 in
    --app) app=$2; shift 2 ;;
    --fixture) fixture=$2; shift 2 ;;
    --scenario) scenario=$2; shift 2 ;;
    --out) out=$2; shift 2 ;;
    --lane) lane=$2; shift 2 ;;
    --wrapper) wrapper=$2; shift 2 ;;
    --timeout) timeout_s=$2; shift 2 ;;
    --allow-exec) allow_exec="$allow_exec $2 "; shift 2 ;;
    --controls) mode=controls; shift ;;
    --parse) mode=parse; parse_log=$2; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

# Counts of a strace log: prints "execs=<n> failed=<n> git=<n> gitfailed=<n>" and the git lines. The first exec of the
# log is the traced program itself (not counted). Works on `-f` logs ("[pid N] execve(" or "N  execve(").
count_log() {
  awk '
    /execve\(|execveat\(/ {
      line = $0
      sub(/^\[pid +[0-9]+\] +/, "", line); sub(/^[0-9]+ +/, "", line); sub(/^[0-9.]+ +/, "", line)
      if (!seen) { seen = 1; next }
      execs++
      path = line; sub(/^execve(at)?\(/, "", path)
      if (line ~ /^execveat\(/) sub(/^[^,]*, */, "", path)
      sub(/^"/, "", path); sub(/".*$/, "", path)
      n = split(path, parts, "/"); base = parts[n]
      failed = (line ~ /= -1 E/)
      if (failed) fail++
      if (base == "git" || base ~ /^git-/) { git++; if (failed) gitfailed++; print "git-exec: " line }
      else { print "other-exec: " base }
    }
    END { printf "execs=%d failed=%d git=%d gitfailed=%d\n", execs, fail, git, gitfailed }
  ' "$1"
}

# The exit value of the last `end` event of a trace ("" when there is no end event or it has no exit value).
trace_end_exit() {
  grep '"ev":"end"' "$1" 2>/dev/null | tail -n 1 | sed -n 's/.*"exit":\(-\{0,1\}[0-9][0-9]*\).*/\1/p'
}

# Number of non-Git execs in a strace log that are not in $allow_exec.
count_others() {
  n=0
  for name in $(count_log "$1" | sed -n 's/^other-exec: //p'); do
    case "$allow_exec" in *" $name "*) ;; *) n=$((n + 1)) ;; esac
  done
  echo $n
}

field() { echo "$1" | tr ' ' '\n' | sed -n "s/^$2=//p" | head -n 1; }

if [ "$mode" = parse ]; then
  count_log "$parse_log"
  exit 0
fi

command -v strace >/dev/null 2>&1 || { echo "strace is not installed (apt-get install strace)." >&2; exit 2; }
work=$(mktemp -d "${TMPDIR:-/tmp}/simplegit-nogit.XXXXXX") || exit 2
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/home" "$work/tripwire"
: > "$work/gitconfig"

# The tripwire: a `git` that logs and exits 1 (and a git-* alias is not needed: Git's own helpers are found through it).
cat > "$work/tripwire/git" <<'TRIP'
#!/bin/sh
printf 'utc_ms=%s\tpid=%s\tppid=%s\targs=%s\n' "$(date +%s%3N)" "$$" "$PPID" "$*" >> "${SGD_TRIPWIRE_LOG:-/dev/null}"
echo "tripwire git: launch of git $*" >&2
exit 1
TRIP
chmod +x "$work/tripwire/git"

# Runs "$@" under strace in one lane. $1 = lane, $2 = run folder; the rest is the command. Prints one result line and
# sets last_git, last_tripwire, last_execs, last_exit.
run_lane() {
  lane_name=$1; run=$2; shift 2
  mkdir -p "$run"
  : > "$run/tripwire.log"
  case $lane_name in
    tripwire) lane_path="$work/tripwire:$PATH" ;;
    *) lane_path=$PATH ;;
  esac
  (
    export PATH="$lane_path" HOME="$work/home" GIT_CONFIG_GLOBAL="$work/gitconfig" GIT_TERMINAL_PROMPT=0
    export SGD_TRIPWIRE_LOG="$run/tripwire.log" SIMPLE_GIT_DESKTOP_SETTINGS_PATH="$work/settings.json"
    unset GIT_DIR GIT_WORK_TREE
    # The tripwire is also seeded through a saved GitPath and SIMPLE_GIT_DESKTOP_GIT (the other ways the app finds a Git).
    if [ "$lane_name" = tripwire ]; then
      printf '{"CheckForUpdates":false,"GitPath":"%s"}' "$work/tripwire/git" > "$work/settings.json"
      export SIMPLE_GIT_DESKTOP_GIT="$work/tripwire/git"
    else
      printf '{"CheckForUpdates":false}' > "$work/settings.json"
    fi
    if [ -n "${trace:-}" ]; then
      export SIMPLE_GIT_DESKTOP_BENCH_TRACE="$run/trace.jsonl" SIMPLE_GIT_DESKTOP_BENCH_SCENARIO=cold-launch
    fi
    # shellcheck disable=SC2086
    exec timeout "$timeout_s" $wrapper strace -f -qq -ttt -s 400 -e trace=execve,execveat -o "$run/strace.log" "$@"
  ) > "$run/stdout.txt" 2> "$run/stderr.txt"
  last_exit=$?
  counts=$(count_log "$run/strace.log" | tail -n 1)
  count_log "$run/strace.log" | grep '^git-exec' > "$run/git-execs.txt"
  last_others=$(count_others "$run/strace.log")
  last_execs=$(field "$counts" execs); last_git=$(field "$counts" git); last_gitfailed=$(field "$counts" gitfailed)
  # (grep -c prints 0 and exits 1 on an empty log: adding an "|| echo 0" would give two numbers)
  last_tripwire=$(grep -c . "$run/tripwire.log" 2>/dev/null)
  last_tripwire=${last_tripwire:-0}
}

if [ "$mode" = controls ]; then
  out=${out:-$work/controls}; mkdir -p "$out"; ok=1
  check() { # id title expectation-ok(0/1) detail
    if [ "$3" = 1 ]; then echo "[OK]         $1 $2: $4"; else echo "[UNEXPECTED] $1 $2: $4"; ok=0; fi
  }
  run_lane tripwire "$out/B1" sh -c 'git status --short'
  check B1 "sh runs git (tripwire on PATH): grandchild" "$([ "$last_git" -ge 1 ] && [ "$last_tripwire" -eq 1 ] && echo 1 || echo 0)" "git execs=$last_git tripwire lines=$last_tripwire"
  run_lane tripwire "$out/B2" sh -c 'sh -c "git --version"'
  check B2 "sh -> sh -> git: two levels" "$([ "$last_git" -ge 1 ] && [ "$last_tripwire" -eq 1 ] && echo 1 || echo 0)" "git execs=$last_git tripwire lines=$last_tripwire"
  # (by path: a shell that searches PATH may look with stat first and then try no exec at all, as dash does)
  run_lane real "$out/C1" sh -c '/nonexistent-folder/git status'
  check C1 "failed launch (a git that does not exist): strace still sees the attempt" "$([ "$last_git" -ge 1 ] && [ "$last_gitfailed" -ge 1 ] && [ "$last_tripwire" -eq 0 ] && echo 1 || echo 0)" "git execs=$last_git failed=$last_gitfailed tripwire lines=$last_tripwire (the tripwire cannot see it)"
  run_lane tripwire "$out/D1" sh -c 'true'
  check D1 "negative control: starts nothing" "$([ "$last_git" -eq 0 ] && [ "$last_tripwire" -eq 0 ] && echo 1 || echo 0)" "git execs=$last_git tripwire lines=$last_tripwire"
  run_lane tripwire "$out/E1" sh -c '/bin/echo hello'
  check E1 "non-Git child is counted as an exec, not as Git, and as an OTHER child" "$([ "$last_execs" -ge 1 ] && [ "$last_git" -eq 0 ] && [ "$last_others" -ge 1 ] && echo 1 || echo 0)" "execs=$last_execs git=$last_git others=$last_others"
  allow_exec=" echo "
  run_lane tripwire "$out/E2" sh -c '/bin/echo hello'
  check E2 "an --allow-exec name is not an OTHER child" "$([ "$last_others" -eq 0 ] && echo 1 || echo 0)" "others=$last_others (echo allowed)"
  allow_exec=
  # The end-event rule: a trace's exit value is read, a missing one is detected.
  printf '%s\n' '{"ev":"usable"}' '{"ev":"end","scenario":"cold-launch","exit":1}' > "$work/t-fail.jsonl"
  printf '%s\n' '{"ev":"end","scenario":"cold-launch"}' > "$work/t-noexit.jsonl"
  printf '%s\n' '{"ev":"end","exit":0}' > "$work/t-ok.jsonl"
  check F1 "end exit 1 is read as 1" "$([ "$(trace_end_exit "$work/t-fail.jsonl")" = 1 ] && echo 1 || echo 0)" "got '$(trace_end_exit "$work/t-fail.jsonl")'"
  check F2 "end without an exit value reads as empty (the gate fails it)" "$([ -z "$(trace_end_exit "$work/t-noexit.jsonl")" ] && echo 1 || echo 0)" "got '$(trace_end_exit "$work/t-noexit.jsonl")'"
  check F3 "end exit 0 is read as 0" "$([ "$(trace_end_exit "$work/t-ok.jsonl")" = 0 ] && echo 1 || echo 0)" "got '$(trace_end_exit "$work/t-ok.jsonl")'"
  if [ "$ok" = 1 ]; then echo "CONTROLS PASS"; exit 0; else echo "CONTROLS FAIL"; exit 1; fi
fi

[ -n "$app" ] && [ -x "$app" ] || { echo "--app <executable> is required" >&2; exit 2; }
out=${out:-$work/gate}; mkdir -p "$out"
case $scenario in
  startup) [ -d "${fixture:-}" ] || { echo "--fixture <checkout> is required for startup" >&2; exit 2; }; set -- "$app" "$fixture"; trace=1 ;;
  version) set -- "$app" --version; trace= ;;
  selfcheck:*) set -- "$app" --selfcheck --area "${scenario#selfcheck:}"; trace= ;;
  *) echo "unknown scenario: $scenario" >&2; exit 2 ;;
esac
export trace

overall=1
case $lane in both) lanes="real tripwire" ;; *) lanes=$lane ;; esac
echo "gate (linux): app=$(basename "$app") scenario=$scenario lanes=$lanes logs=$out"
for l in $lanes; do
  run_lane "$l" "$out/$l" "$@"
  reasons=
  [ "$last_git" -gt 0 ] && reasons="$reasons; $last_git exec(s) of git (including failed ones)"
  [ "$last_tripwire" -gt 0 ] && reasons="$reasons; the tripwire logged $last_tripwire launch(es)"
  [ "$last_others" -gt 0 ] && reasons="$reasons; $last_others other exec(s) (a child that is not Git; accept names with --allow-exec)"
  [ "$last_exit" -ne 0 ] && reasons="$reasons; exit code $last_exit"
  if [ "${trace:-}" = 1 ]; then
    for ev in window usable end; do grep -q "\"ev\":\"$ev\"" "$out/$l/trace.jsonl" 2>/dev/null || reasons="$reasons; trace has no $ev event"; done
    end_exit=$(trace_end_exit "$out/$l/trace.jsonl")
    if grep -q '"ev":"end"' "$out/$l/trace.jsonl" 2>/dev/null; then
      if [ -z "$end_exit" ]; then reasons="$reasons; the trace's end event has no exit value"
      elif [ "$end_exit" != 0 ]; then reasons="$reasons; the trace's end event says exit $end_exit"; fi
    fi
  fi
  if [ -z "$reasons" ]; then verdict=PASS; else verdict=FAIL; overall=0; fi
  echo "[$l] $verdict  execs=$last_execs git=$last_git gitfailed=$last_gitfailed others=$last_others tripwire=$last_tripwire exit=$last_exit"
  [ -n "$reasons" ] && echo "           ${reasons#; }"
  cat "$out/$l/git-execs.txt" 2>/dev/null | sed 's/^/           /'
done
# Keep the logs: copy them out of the temporary folder.
keep=${GATE_LOGS:-}
if [ -n "$keep" ]; then mkdir -p "$keep" && cp -R "$out/." "$keep/"; echo "logs copied to $keep"; fi
if [ "$overall" = 0 ]; then echo "GATE FAIL"; exit 1; fi
if [ "$lane" != both ]; then echo "GATE PARTIAL (lane $lane only; this is not a pass: run --lane both for GATE PASS)"; exit 3; fi
echo "GATE PASS"; exit 0
