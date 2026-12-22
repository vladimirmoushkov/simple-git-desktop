#!/usr/bin/env bash
# The night's functional suites, through the build slot. The coordinator starts it (in the background):
#     SGD_WORKTREES=<folder> SGD_SLOT=<build slot script> bash tools/nogit/night-suites.sh        (Windows, Git Bash)
#     SGD_WORKTREES=<folder> SGD_CARGO=<cargo wrapper> bash tools/nogit/night-suites.sh           (Linux)
# SGD_WORKTREES holds the script's two worktrees. Exactly one of these says how cargo runs:
#   SGD_SLOT    a pwsh script that runs the given cargo command (Windows);
#   SGD_CARGO   a program that takes cargo's arguments and is run inside a worktree. It queues the builds, has the
#               test Git and the build folder of that worktree, and is put on PATH.
# With SGD_CARGO, these are optional:
#   SGD_SUITE         a program "<n>/<of> <log>" that runs share n of sgd_core's functional tests of the worktree it is
#                     started in (after that worktree's build); it replaces the core steps below, in SGD_SUITE_SHARES
#                     shares (2). The transport binaries are Windows only, so none is left out.
# Always optional:
#   SGD_BRANCHES      replaces the list below: "<branch> <yes|no>;<branch> <yes|no>"
#   SGD_ONLY          a regular expression: only the steps whose name matches run. Such a run writes no record.
#   SGD_ANY_TIME=1    no waiting for 19:00 and no end at 06:45 (a machine nobody works on).
# The OPENSSL_* variables are the caller's. Results go to
# SGD_SUITES_OUT (default: artifacts/nogit/suites of this checkout, where packaging/release.ps1 looks for the records).
# Without SGD_ANY_TIME: started by day it waits for 19:00 and starts nothing after 06:10. No step runs past 06:45 (owner's rule): each step's
# time limit is cut to the time left, a step with less than its usual time left is not started, and a step stopped for
# this counts as NOTSTARTED, not FAIL. Nothing here measures: SGD_MEASURE is unset.
#
# It tests commits, not the agents' worktrees: each branch of the list below is resolved to its commit WHEN THE SCRIPT IS
# STARTED (so start it after the day's merges), and checked out, detached, in one of its own two worktrees,
# $SGD_WORKTREES/nogit-suites-a and -b. Uncommitted work in an agent's worktree is not tested; the log says so.
#
# For each branch: sgd_core, the small crates (sgd_model, sgd_trace, sgd_selfcheck_macros: CI runs the whole workspace),
# sgd_workspace and sgd_app, one test binary or a small group per slot call, with the functional --skip list and the
# transport tests on. Then, for a branch marked for it, the app is built and `--selfcheck` runs one area per call.
# The first branch runs alone in worktree a. The others run two at a time, one in each worktree, one call each.
# Every step that did not pass runs once more at the end, alone.
#
# Results, in this folder: night-suites-MMDD.log (one line per step, a summary at the end; MMDD is the evening's date),
# night-suites-MMDD/ (the full output of each step), night-suites.pid (its PID, on Windows the Windows one: stop it by
# that PID only),
# durations.tsv (how long each step took when it passed), and records/<commit>.txt for each branch whose every step
# passed on an unchanged tree (release.ps1 reads these).
#
# No set -e: a failed step must not end the night, so each command that matters has its result read.
set -u

# ---- the branches, in order: <branch>  <self-checks: yes|no> ----------------------------------------------------------
BRANCHES=(
  "nogit/main        yes"
  "nogit/merge-walk  no"
  "nogit/writer      no"
  "nogit/sha256      no"
)
# ----------------------------------------------------------------------------------------------------------------------
if [ -n "${SGD_BRANCHES:-}" ]; then IFS=';' read -r -a BRANCHES <<< "$SGD_BRANCHES"; fi

# Git Bash has a Windows PID for each of its processes; elsewhere there is none.
WINDOWS=0; [ -r /proc/$$/winpid ] && WINDOWS=1
if [ "$WINDOWS" = 1 ]; then
  export PATH=$PATH:/usr/bin:/bin:/mingw64/bin     # openssl and ssh-keygen for the transport tests
  SYSTEM=windows-x64
  here_pwd() { pwd -W; }
else
  SYSTEM=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m | sed 's/^x86_64$/x64/; s/^aarch64$/arm64/')
  here_pwd() { pwd; }
fi
WTS=${SGD_WORKTREES:?the folder that holds the worktrees}
SLOT=${SGD_SLOT:-}
CARGO_RUN=${SGD_CARGO:-}
SUITE=${SGD_SUITE:-}
SHARES=${SGD_SUITE_SHARES:-2}
ONLY=${SGD_ONLY:-}
ANY_TIME=${SGD_ANY_TIME:-}
if [ -n "$SLOT" ] && [ -n "$CARGO_RUN" ] || [ -z "$SLOT$CARGO_RUN" ]; then
  echo "night-suites.sh: set SGD_SLOT or SGD_CARGO (one of them)" >&2; exit 2
fi
if [ -n "$SUITE" ] && [ -z "$CARGO_RUN" ]; then echo "night-suites.sh: SGD_SUITE needs SGD_CARGO" >&2; exit 2; fi
if [ -n "$CARGO_RUN" ]; then PATH=$(dirname "$CARGO_RUN"):$PATH; export PATH; fi
HERE=${SGD_SUITES_OUT:-$(cd "$(dirname "$0")/../.." && here_pwd)/artifacts/nogit/suites}
mkdir -p "$HERE"
SUITES_A=$WTS/nogit-suites-a
SUITES_B=$WTS/nogit-suites-b
# the slot picks the test Git (CI's) and puts it first on PATH when the variable is not set
unset SGD_MEASURE SGD_MEASURE_TIMEOUT CARGO_TARGET_DIR SIMPLE_GIT_DESKTOP_TEST_GIT SGD_SPEED_REPS SGD_SPEED_FILES
export SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1 PYTHONDONTWRITEBYTECODE=1
SKIP="--skip speed --skip timing --skip perf --skip bench --skip flush_to_disk"
OPTS="--profile dev-opt --locked"
CORE_GROUP=8
WORKSPACE_GROUP=5
TEST_LIMIT=10800   # seconds: a call that takes longer (its wait for a slot included) is stopped, with its children
CHECK_LIMIT=3600

running() {
  if [ "$WINDOWS" = 1 ]; then tasklist //FI "PID eq $1" //NH 2>/dev/null | grep -qi 'bash'
  else tr '\0' ' ' 2>/dev/null < "/proc/$1/cmdline" | grep -q 'night-suites'; fi
}
if [ -f "$HERE/night-suites.pid" ]; then
  old=$(cat "$HERE/night-suites.pid")
  if running "$old"; then
    echo "night-suites.sh is already running (PID $old)" >&2
    exit 1
  fi
fi
if [ "$WINDOWS" = 1 ]; then cat /proc/$$/winpid; else echo $$; fi > "$HERE/night-suites.pid"

# The night is named after its evening.
if [ "$(date +%H%M)" -lt 0610 ]; then NIGHT=$(date -d yesterday +%m%d); else NIGHT=$(date +%m%d); fi
LOG=$HERE/night-suites-$NIGHT.log
OUT=$HERE/night-suites-$NIGHT
RECORDS=$HERE/records
DURATIONS=$HERE/durations.tsv
mkdir -p "$OUT" "$RECORDS"
rm -rf "$OUT"/claim.* "$OUT"/running.*
rm -f "$OUT"/*.changed "$OUT"/*.start
touch "$DURATIONS"
RES=$OUT/results.tsv      # name step status passed failed ignored
AGAIN=$OUT/again.tsv      # name worktree step limit cargo-arguments... (to run once more)
: > "$RES"; : > "$AGAIN"

say() { echo "$(date '+%Y-%m-%d %H:%M:%S') $*" >> "$LOG"; }

# Nothing starts after DEADLINE (06:10); nothing runs after END (a minute before 06:45). Started between those two, the
# night that is ending gets nothing: the run waits for the evening.
if [ "$(date +%H%M)" -lt 0610 ]; then DEADLINE=$(date -d "today 06:10" +%s); else DEADLINE=$(date -d "tomorrow 06:10" +%s); fi
END=$((DEADLINE + 34 * 60))
[ -z "$ANY_TIME" ] || { DEADLINE=$(($(date +%s) + 7 * 86400)); END=$DEADLINE; }
late() { [ "$(date +%s)" -ge "$DEADLINE" ]; }

# This script's Git calls in a worktree; the ceiling keeps them from finding any checkout above the worktrees.
wt_git() { GIT_CEILING_DIRECTORIES=$WTS git -C "$WT" "$@"; }
dirt() { wt_git --no-optional-locks status --porcelain 2>&1; }
head_of() { wt_git rev-parse HEAD 2>/dev/null; }

# Sets NAME, BRANCH, CHECKS and COMMIT from entry $1 of the list.
declare -A COMMITS
entry() {
  read -r BRANCH CHECKS <<< "${BRANCHES[$1]}"
  NAME=${BRANCH//\//-}
  COMMIT=${COMMITS[$NAME]:-}
}

# What a branch's own worktree holds that is not committed (read only).
note_uncommitted() {
  local own count
  own=$(GIT_CEILING_DIRECTORIES=$WTS git -C "$SUITES_A" worktree list --porcelain |
    awk -v want="branch refs/heads/$BRANCH" '/^worktree / { path = substr($0, 10) } $0 == want { print path }')
  [ -n "$own" ] || return 0
  count=$(GIT_CEILING_DIRECTORIES=$WTS git -C "$own" --no-optional-locks status --porcelain 2>/dev/null | grep -c .)
  [ "$count" -gt 0 ] && say "branch=$BRANCH note: $count uncommitted entries in its worktree are NOT tested; the commit ${COMMIT:0:8} is"
}

# Puts $COMMIT, detached, into the worktree $WT. Only a worktree of this script is ever cleaned.
prepare() {
  case $WT in "$SUITES_A" | "$SUITES_B") ;; *) return 1 ;; esac
  [ -d "$WT" ] || { say "worktree $WT is missing"; return 1; }
  local top left
  top=$(wt_git rev-parse --show-toplevel 2>/dev/null)
  [ "${top,,}" = "${WT,,}" ] || { say "$WT is not the top of a worktree (git says '$top'): left alone"; return 1; }
  if wt_git symbolic-ref -q HEAD > /dev/null; then say "$WT is on a branch, not detached: left alone"; return 1; fi
  left=$(dirt | grep -c .)
  if [ "$left" -gt 0 ]; then
    say "removing $left leftover entries from $WT"
    wt_git reset -q --hard && wt_git clean -qfd || return 1
  fi
  wt_git checkout -q --detach "$COMMIT" || return 1
  [ "$(head_of)" = "$COMMIT" ] && [ -z "$(dirt)" ]
}

mark() { echo "$*" >> "$OUT/$NAME.changed"; say "branch=$BRANCH CHANGED: $*"; }
result() { printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$NAME" "$1" "$2" "${3:-0}" "${4:-0}" "${5:-0}" >> "$RES"; }

# A source file of the tree written after the stamp (the slot itself touches the crate roots of a new target folder).
touched_since() {
  find "$WT/crates" "$WT/third_party" "$WT/Cargo.toml" "$WT/Cargo.lock" -type f -newer "$1" \
    ! -path '*/__pycache__/*' ! -path '*/crates/*/src/lib.rs' ! -path '*/crates/*/src/main.rs' \
    ! -path '*/crates/*/build.rs' -print -quit 2>/dev/null
}

# invoke <limit> <log> <cargo arguments...>: one slot call in the worktree, stopped (by its own PID) past the limit,
# which sets TIMED_OUT.
TIMED_OUT=0
invoke() {
  local limit=$1 out=$2; shift 2
  TIMED_OUT=0
  # Outside Windows the call gets a process group of its own (setsid), so that stopping it stops its children.
  (
    cd "$WT" || exit 97
    if [ "$1" = suite ]; then
      # the suite writes cargo's output to a file of its own: put it behind its summary, where counts() reads it
      setsid "$SUITE" "$2" "$out.tests" &
      trap 'kill -TERM -- "-$!" 2>/dev/null' TERM
      wait "$!"; rc=$?
      cat "$out.tests" 2>/dev/null
      exit "$rc"
    elif [ -n "$CARGO_RUN" ]; then shift; exec setsid "$CARGO_RUN" "$@"
    else exec pwsh -NoProfile -File "$SLOT" "$@"; fi
  ) > "$out" 2>&1 &
  local pid=$! begun=$SECONDS win
  # outside Windows the call is not in this script's process group: it is noted so that a stopped run stops it too
  [ "$WINDOWS" = 1 ] || echo "$1" > "$OUT/running.$pid"
  while kill -0 "$pid" 2>/dev/null; do
    if [ $((SECONDS - begun)) -ge "$limit" ]; then
      if [ "$WINDOWS" = 1 ]; then
        win=$(cat "/proc/$pid/winpid" 2>/dev/null)
        [ -n "$win" ] && taskkill //T //F //PID "$win" >> "$out" 2>&1
      elif [ "$1" = suite ]; then kill -TERM "$pid" 2>/dev/null   # its trap stops the suite's group
      else kill -TERM -- "-$pid" 2>/dev/null; fi
      echo "night-suites: stopped after $limit s" >> "$out"
      TIMED_OUT=1
      break
    fi
    sleep 3
  done
  wait "$pid"; local rc=$?
  rm -f "$OUT/running.$pid"
  return $rc
}

# "<passed> <failed> <ignored>" from cargo's result lines, or from the self-check's "--- N passed, M failed" lines.
counts() {
  awk '/^test result:/ { for (i = 2; i <= NF; i++) { if ($i == "passed;") p += $(i-1); if ($i == "failed;") f += $(i-1); if ($i == "ignored;") g += $(i-1) } }
       /^--- [0-9]+ passed, [0-9]+ failed/ { p += $2; f += $4 }
       END { print p+0, f+0, g+0 }' "$1"
}

# The usual seconds of a step: what it took when it last passed (this branch, or else any), or else a guess.
usual_of() {
  local seen
  seen=$(awk -v n="$NAME" -v s="$1" '$2 == s { any = $3; if ($1 == n) own = $3 } END { if (own != "") print own; else if (any != "") print any }' "$DURATIONS")
  if [ -n "$seen" ]; then echo "$seen"; return; fi
  case $1 in
    core-transport | app) echo 1500 ;;
    core-doc | ws-doc | small-crates) echo 300 ;;
    selfcheck-changes) echo 1500 ;;
    *) echo 900 ;;
  esac
}

# step <name> <limit> <run once more when it does not pass: 1 or 0> <cargo arguments...>   (NAME and WT are set)
step() {
  local name=$1 limit=$2 again=$3; shift 3
  if [ -n "$ONLY" ] && ! [[ ${name%+again} =~ $ONLY ]]; then return; fi
  local out=$OUT/$NAME-$name.log stamp=$OUT/$NAME.stamp usual left cut=0 reason=""
  usual=$(usual_of "${name%+again}")
  left=$((END - $(date +%s)))
  if late; then reason="past 06:10"; elif [ "$left" -le 0 ]; then reason="no time left before 06:45"; elif [ "$left" -lt "$usual" ]; then reason="$left s left to 06:45, it usually takes $usual s"; fi
  if [ -n "$reason" ]; then
    say "branch=$BRANCH step=$name result=NOTSTARTED ($reason)"
    case $name in *+again) ;; *) result "$name" NOTSTARTED ;; esac   # a second try not made leaves the first result
    return
  fi
  if [ "$limit" -gt "$left" ]; then limit=$left; cut=1; fi

  local dirty head
  dirty=$(dirt); head=$(head_of)
  if [ -n "$dirty" ] || [ "$head" != "$COMMIT" ]; then
    mark "before $name: HEAD ${head:0:8}, $(printf '%s' "$dirty" | grep -c .) uncommitted entries"
    say "branch=$BRANCH step=$name result=SKIPPED (the worktree does not hold ${COMMIT:0:8} unchanged)"; result "$name" SKIPPED; return
  fi

  touch "$stamp"
  local begun rc p f g status names edited seconds
  begun=$(date +%s)
  invoke "$limit" "$out" "$@"; rc=$?
  seconds=$(( $(date +%s) - begun ))
  if [ "$TIMED_OUT" -eq 1 ] && [ "$cut" -eq 1 ]; then
    say "branch=$BRANCH step=$name head=${head:0:8} result=NOTSTARTED (stopped before 06:45 after $seconds s) log=night-suites-$NIGHT/$NAME-$name.log"
    case $name in *+again) ;; *) result "$name" NOTSTARTED ;; esac
    return
  fi
  read -r p f g <<< "$(counts "$out")"
  status=PASS; [ "$rc" -eq 0 ] || status=FAIL
  edited=$(touched_since "$stamp")
  if [ "$(head_of)" != "$head" ] || [ -n "$(dirt)" ] || [ -n "$edited" ]; then
    mark "during $name: the worktree changed${edited:+ (for one, ${edited#"$WT"/})}"
    status=CHANGED
  fi
  names=$( { grep -E '^test .* \.\.\. FAILED$' "$out" | awk '{print $2}'; grep -E '^FAIL ' "$out" | awk '{print $2}'; } | head -8 | tr '\n' ' ')
  [ "$rc" -ne 0 ] && [ "$f" -eq 0 ] && names="${names:-no failed test counted: a compile error, a crash, a refused slot or the time limit; see the log}"
  say "branch=$BRANCH step=$name head=${head:0:8} result=$status exit=$rc passed=$p failed=$f ignored=$g seconds=$seconds log=night-suites-$NIGHT/$NAME-$name.log${names:+ failures: $names}"
  result "$name" "$status" "$p" "$f" "$g"
  [ "$status" = PASS ] && echo "$NAME ${name%+again} $seconds" >> "$DURATIONS"
  if [ "$status" != PASS ] && [ "$again" -eq 1 ]; then echo "$NAME $WT $name $limit $*" >> "$AGAIN"; fi
}

# The test binaries of a crate (tests/*.rs and tests/*/main.rs).
targets() {
  cd "$WT/crates/$1/tests" 2>/dev/null || return 0
  { for f in *.rs; do [ -f "$f" ] && echo "${f%.rs}"; done
    for d in */; do [ -f "${d}main.rs" ] && echo "${d%/}"; done
  } | LC_ALL=C sort
}

# groups <crate> <prefix> <size> <binary...>
groups() {
  local crate=$1 prefix=$2 size=$3; shift 3
  local group=() n=0 t
  for t in "$@"; do
    group+=(--test "$t")
    if [ ${#group[@]} -ge $((size * 2)) ]; then
      n=$((n + 1)); step "$prefix-$(printf %02d $n)" $TEST_LIMIT 1 cargo test -p "$crate" $OPTS --no-fail-fast "${group[@]}" -- $SKIP
      group=()
    fi
  done
  if [ ${#group[@]} -gt 0 ]; then
    n=$((n + 1)); step "$prefix-$(printf %02d $n)" $TEST_LIMIT 1 cargo test -p "$crate" $OPTS --no-fail-fast "${group[@]}" -- $SKIP
  fi
}

# The areas the tree's binary runs under `--selfcheck --area all`.
areas() {
  grep -E '^pub const AREAS' "$WT/crates/sgd_app/src/selfcheck/mod.rs" 2>/dev/null | sed 's/^[^=]*=//' | grep -oE '[a-z_]+'
}

# Everything of entry $1, in the worktree $WT.
branch_run() {
  entry "$1"
  if [ -z "$COMMIT" ]; then say "branch=$BRANCH SKIPPED: no such branch"; result suites SKIPPED; return; fi
  # A commit is tested once (its record is per commit, and the earlier branch of the list has the self-checks).
  local j own=$COMMIT same=""
  for ((j = 0; j < $1; j++)); do
    entry "$j"
    if [ "$COMMIT" = "$own" ]; then same=$BRANCH; break; fi
  done
  entry "$1"
  if [ -n "$same" ]; then say "branch=$BRANCH SKIPPED: the same commit as $same, which is tested"; return; fi
  if ! prepare; then say "branch=$BRANCH SKIPPED: ${COMMIT:0:8} could not be checked out in $WT"; result suites SKIPPED; return; fi
  echo "$COMMIT" > "$OUT/$NAME.start"
  say "branch=$BRANCH start: head=${COMMIT:0:8} worktree=$WT self-checks=$CHECKS"
  local tip
  tip=$(wt_git rev-parse --verify -q "refs/heads/$BRANCH")
  [ "$tip" = "$COMMIT" ] || say "branch=$BRANCH note: it has moved to ${tip:0:8} since the start; ${COMMIT:0:8} is tested"

  # sgd_core: the binaries that use the transport tests' servers go together, one test at a time (as in CI).
  if [ -n "$SUITE" ]; then
    # the suite runs after a build of this worktree; it covers the library and every test binary of sgd_core
    step core-build $TEST_LIMIT 1 cargo build -p sgd_core $OPTS --tests --examples
    local share
    for ((share = 1; share <= SHARES; share++)); do
      step "core-share-$share" $TEST_LIMIT 1 suite "$share/$SHARES"
    done
  else
  local all served plain
  all=$(targets sgd_core)
  served=$(cd "$WT/crates/sgd_core/tests" 2>/dev/null && grep -l 'native_transport/harness.rs' -- *.rs | sed 's/\.rs$//' | LC_ALL=C sort)
  plain=$(grep -vxF -f <(printf '%s\n' "${served:-//none}") <<< "$all")
  step core-lib $TEST_LIMIT 1 cargo test -p sgd_core $OPTS --no-fail-fast --lib -- $SKIP
  groups sgd_core core $CORE_GROUP $plain
  if [ -n "$served" ]; then
    local t list=()
    for t in $served; do list+=(--test "$t"); done
    step core-transport $TEST_LIMIT 1 cargo test -p sgd_core $OPTS --no-fail-fast "${list[@]}" -- $SKIP --test-threads=1
  fi
  fi
  step core-doc $TEST_LIMIT 1 cargo test -p sgd_core $OPTS --no-fail-fast --doc -- $SKIP

  local small=() c
  for c in sgd_model sgd_trace sgd_selfcheck_macros; do [ -d "$WT/crates/$c" ] && small+=(-p "$c"); done
  [ ${#small[@]} -gt 0 ] && step small-crates $TEST_LIMIT 1 cargo test "${small[@]}" $OPTS --no-fail-fast -- $SKIP

  step ws-lib $TEST_LIMIT 1 cargo test -p sgd_workspace $OPTS --no-fail-fast --lib -- $SKIP
  groups sgd_workspace ws $WORKSPACE_GROUP $(targets sgd_workspace)
  step ws-doc $TEST_LIMIT 1 cargo test -p sgd_workspace $OPTS --no-fail-fast --doc -- $SKIP
  step app $TEST_LIMIT 1 cargo test -p sgd_app $OPTS --no-fail-fast -- $SKIP

  [ "$CHECKS" = yes ] || return 0
  step app-build $TEST_LIMIT 1 cargo build -p sgd_app $OPTS --bin simple-git-desktop
  local area list
  list=$(areas)
  if [ -z "$list" ]; then say "branch=$BRANCH note: the list of self-check areas was not found: running all in one call"; list=all; fi
  for area in $list; do
    step "selfcheck-$area" $CHECK_LIMIT 1 cargo run -p sgd_app $OPTS --bin simple-git-desktop -- --selfcheck --area "$area"
  done
}

# The next branch nobody has taken, in this worker's worktree, until none is left.
worker() {
  WT=$1
  local i
  for ((i = 1; i < ${#BRANCHES[@]}; i++)); do
    mkdir "$OUT/claim.$i" 2>/dev/null || continue
    branch_run "$i"
  done
}

say "night suites on $SYSTEM${ONLY:+, only the steps matching '$ONLY' (no record)}${ANY_TIME:+, at any time}"
limits="nothing starts after $(date -d "@$DEADLINE" '+%H:%M on %d %b'), nothing runs after 06:45"
[ -z "$ANY_TIME" ] || limits="no time of day limits"
say "night suites: pid $(cat "$HERE/night-suites.pid"); $limits"
for ((i = 0; i < ${#BRANCHES[@]}; i++)); do
  entry $i
  COMMITS[$NAME]=$(GIT_CEILING_DIRECTORIES=$WTS git -C "$SUITES_A" rev-parse --verify -q "refs/heads/$BRANCH^{commit}" || true)
  entry $i
  say "branch=$BRANCH commit=${COMMIT:-none} self-checks=$CHECKS"
  [ -n "$COMMIT" ] && note_uncommitted
done

if [ -z "$ANY_TIME" ] && [ "$(date +%H%M)" -ge 0610 ] && [ "$(date +%H%M)" -lt 1900 ]; then
  say "waiting for 19:00"
  begin=$(date -d "today 19:00" +%s)
  while [ "$(date +%s)" -lt "$begin" ]; do sleep 60; done
fi

# Outside Windows, stopping the script by its PID (TERM) stops what runs: its workers and their cargo calls.
stop_all() {
  trap - TERM INT
  local file pid
  pkill -TERM -P $$ 2>/dev/null
  for file in "$OUT"/running.*; do
    [ -f "$file" ] || continue
    pid=${file##*.}
    if [ "$(cat "$file")" = suite ]; then kill -TERM "$pid" 2>/dev/null; else kill -TERM -- "-$pid" 2>/dev/null; fi
    rm -f "$file"
  done
  say "night suites: stopped"
  exit 143
}
[ "$WINDOWS" = 1 ] || trap stop_all TERM INT

# The first branch alone, then the rest two at a time.
( WT=$SUITES_A; branch_run 0 ) &
wait
worker "$SUITES_A" &
worker "$SUITES_B" &
wait

# Every step that did not pass, once more, one at a time (a time limit that failed beside another run is not a finding).
if [ -s "$AGAIN" ]; then
  say "second try, one at a time, of $(wc -l < "$AGAIN") steps"
  mapfile -t lines < "$AGAIN"
  for line in "${lines[@]}"; do
    read -r -a words <<< "$line"
    for ((i = 0; i < ${#BRANCHES[@]}; i++)); do entry $i; [ "$NAME" = "${words[0]}" ] && break; done
    WT=${words[1]}
    if [ "$(head_of)" != "$COMMIT" ] || [ -n "$(dirt)" ]; then
      prepare || { say "branch=$BRANCH step=${words[2]}+again result=SKIPPED (${COMMIT:0:8} could not be checked out)"; continue; }
    fi
    step "${words[2]}+again" "${words[3]}" 0 "${words[@]:4}"
  done
fi

# Summary and records. A step's last try counts.
for ((i = 0; i < ${#BRANCHES[@]}; i++)); do
  entry $i
  start=$(cat "$OUT/$NAME.start" 2>/dev/null || true)
  line=$(awk -F'\t' -v name="$NAME" '
    $1 != name { next }
    { step = $2; again = sub(/\+again$/, "", step)
      if (!(step in last)) order[++n] = step
      else if (again && $3 == "PASS" && last[step] != "PASS") flaky = flaky (flaky ? "," : "") step
      last[step] = $3; p[step] = $4; f[step] = $5; g[step] = $6 }
    END { for (i = 1; i <= n; i++) { s = order[i]; P += p[s]; F += f[s]; G += g[s]
            if (last[s] == "PASS") ok++; else bad = bad (bad ? "," : "") s ":" last[s]
            if (last[s] == "FAIL" || last[s] == "CHANGED") broken++
            if (s ~ /^selfcheck-/) { checks++; if (last[s] != "PASS") checkbad++ } }
          printf "steps=%d passed-steps=%d tests-passed=%d tests-failed=%d ignored=%d flaky=[%s] not-passed=[%s]", n, ok, P, F, G, flaky, bad
          printf "|%d|%d|%d|%d|%d|%s", n, n - ok, checks, checkbad, broken, flaky }' "$RES")
  IFS='|' read -r text total failed checks checkbad broken flaky <<< "$line"
  changed=""; [ -s "$OUT/$NAME.changed" ] && changed=yes
  say "SUMMARY branch=$BRANCH head=${start:0:8}${changed:+ CHANGED-DURING-THE-RUN: not a result for this commit} ${text:-nothing ran}"
  [ -n "$start" ] || continue
  # A failure takes back an earlier night's record of the same commit.
  if [ "${broken:-0}" -gt 0 ] && [ -f "$RECORDS/$start.txt" ]; then
    rm -f "$RECORDS/$start.txt"; say "record: records/$start.txt removed (this run of the commit failed)"
  fi
  # The record of a commit whose every step passed.
  if [ -z "$ONLY" ] && [ -z "$changed" ] && [ "${total:-0}" -gt 0 ] && [ "${failed:-1}" -eq 0 ]; then
    selfchecks=not-run
    [ "$CHECKS" = yes ] && [ "${checks:-0}" -gt 0 ] && [ "${checkbad:-1}" -eq 0 ] && selfchecks=passed
    {
      echo "commit=$start"
      echo "branch=$BRANCH"
      echo "finished=$(date '+%Y-%m-%dT%H:%M:%S')"
      echo "system=$SYSTEM"
      echo "suites=passed"
      echo "selfchecks=$selfchecks"
      echo "flaky=$flaky"
      echo "log=night-suites-$NIGHT.log"
    } > "$RECORDS/$start.txt"
    say "record: records/$start.txt (suites=passed selfchecks=$selfchecks)"
  fi
done
say "night suites: done"
