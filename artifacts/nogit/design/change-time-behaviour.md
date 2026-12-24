# A file with the size and the modification time of the index, though something was done to it

Behaviour only, for whoever writes the code: from runs of Git 2.56.1 on Linux, with the script at the end. Write the code from this
sheet, Git's documentation and the tests, not from Git's source.

## The cases

`f` is tracked, older than the index, and the action would write another version of it. In a later second than the index
one of these happens to it, and then its modification time is what the index has:

- **edited**: other text of the same size is written into it.
- **replaced**: another file with other text of the same size is moved to its name.
- **linked**: a hard link of it is made and removed. The text is the same, and only the change time moved.
- **copied**: a copy of it is moved to its name. The text is the same, but it is another file.

## What Git does

"stops" is with the exit code; `f` is as the person left it then. The columns are `core.trustctime` / `core.checkStat`.

| Action | Done to `f` | true / default | true / minimal | false / default | false / minimal |
|---|---|---|---|---|---|
| merge | edited | stops (2) | **edit lost** | **edit lost** | **edit lost** |
| merge | replaced | stops (2) | **edit lost** | stops (2) | **edit lost** |
| merge | linked | goes on | goes on | goes on | goes on |
| merge | copied | goes on | goes on | goes on | goes on |
| fast-forward | edited | stops (1) | **edit lost** | **edit lost** | **edit lost** |
| fast-forward | replaced | stops (1) | **edit lost** | stops (1) | **edit lost** |
| fast-forward | linked | goes on | goes on | goes on | goes on |
| fast-forward | copied | goes on | goes on | goes on | goes on |
| pick | edited | stops (128) | **edit lost** | **edit lost** | **edit lost** |
| pick | replaced | stops (128) | **edit lost** | stops (128) | **edit lost** |
| pick | linked | goes on | goes on | goes on | goes on |
| pick | copied | goes on | goes on | goes on | goes on |
| switch | edited | stops (1) | **edit lost** | **edit lost** | **edit lost** |
| switch | replaced | stops (1) | **edit lost** | stops (1) | **edit lost** |
| switch | linked | goes on | goes on | goes on | goes on |
| switch | copied | goes on | goes on | goes on | goes on |
| stash | edited | stops (128) | **edit lost** | **edit lost** | **edit lost** |
| stash | replaced | stops (128) | **edit lost** | stops (128) | **edit lost** |
| stash | linked | goes on | goes on | goes on | goes on |
| stash | copied | goes on | goes on | goes on | goes on |
| merge-abort | edited | stops (128) | **edit lost** | **edit lost** | **edit lost** |
| merge-abort | replaced | stops (128) | **edit lost** | stops (128) | **edit lost** |
| merge-abort | linked | stops (128) | goes on | goes on | goes on |
| merge-abort | copied | stops (128) | goes on | stops (128) | goes on |
| pick-abort | edited | stops (128) | **edit lost** | **edit lost** | **edit lost** |
| pick-abort | replaced | stops (128) | **edit lost** | stops (128) | **edit lost** |
| pick-abort | linked | stops (128) | goes on | goes on | goes on |
| pick-abort | copied | stops (128) | goes on | stops (128) | goes on |
| pick-skip | edited | stops (128) | **edit lost** | **edit lost** | **edit lost** |
| pick-skip | replaced | stops (128) | **edit lost** | stops (128) | **edit lost** |
| pick-skip | linked | stops (128) | goes on | goes on | goes on |
| pick-skip | copied | stops (128) | goes on | stops (128) | goes on |

In words:

- With `core.checkStat=minimal` none of the four is noticed, with `core.trustctime=true` neither.
- With `core.trustctime=false` and the default of `core.checkStat`, another file at the name is noticed, and an edit in place is not.
- A merge, a fast-forward, a cherry-pick, a switch and a stash apply go on when the text turns out to be the same. The ways
  back from a stop (`merge --abort`, `cherry-pick --abort` and `--skip`) stop whenever something is noticed, also with the same text.

What Git says when it stops (without the hints, the lines joined):

- merge: `error: Your local changes to the following files would be overwritten by merge:  f Please commit your changes or stash them before you merge. Aborting Merge with strategy ort failed.`
- fast-forward: `error: Your local changes to the following files would be overwritten by merge:  f Please commit your changes or stash them before you merge. Aborting`
- pick: `error: Your local changes to the following files would be overwritten by merge:  f Please commit your changes or stash them before you merge. Aborting fatal: cherry-pick failed`
- switch: `error: Your local changes to the following files would be overwritten by checkout:  f Please commit your changes or stash them before you switch branches. Aborting`
- stash: `error: Your local changes to the following files would be overwritten by merge:  f Please commit your changes or stash them before you merge. Aborting`
- merge-abort: `error: Entry 'f' not uptodate. Cannot merge. fatal: Could not reset index file to revision 'HEAD'.`
- pick-abort: `error: Entry 'f' not uptodate. Cannot merge. fatal: Could not reset index file to revision '<id>'.`
- pick-skip: `error: Entry 'f' not uptodate. Cannot merge. fatal: Could not reset index file to revision '<id>'. error: failed to skip the commit fatal: cherry-pick failed`

## What the engine has to do

- It loses no edit in any row, whatever the two settings say: it stops with nothing changed, or, before the abort of a merge, asks
  the person about the file. This is a known difference from Git (docs/ARCHITECTURE.md).
- It goes on when the text is the same, in the ways back too. Git stops there; nothing is lost by going on.
- Both are so today. Test: `a_file_with_its_times_put_back_stops_git_as_the_sheet_says_and_the_engine_loses_no_edit`.
- The same edit made by another program while the engine is at work, after it looked at the files and before it writes `f`, is
  there afterwards too: right before the write the change time and the number (inode) are compared once more, and the content
  when they moved. Test: `an_edit_with_its_times_put_back_is_kept_at_whatever_step_it_is_made`.
- When only the change time moved at such a moment, the engine goes on. Test: `a_file_whose_change_time_alone_moves_during_a_switch_is_replaced`.
- On Windows the change time is asked of the handle that is open for the look and for the removal: one short call more for each
  file. The tests are for Unix.

## Elsewhere

- An edit in the same second as the index: `native_integrate_racy.rs`.
- An edit in the same second as the file's change time: `native_same_second_edit.rs`.

## The script

```sh
# usage: GIT=<git program> W=<empty folder> bash this
export HOME=$W GIT_CONFIG_NOSYSTEM=1 GIT_AUTHOR_NAME=a GIT_AUTHOR_EMAIL=a@example.com GIT_COMMITTER_NAME=a GIT_COMMITTER_EMAIL=a@example.com GIT_AUTHOR_DATE="1700000000 +0000" GIT_COMMITTER_DATE="1700000000 +0000"
g(){ "$GIT" "$@"; }
OLD="2023-01-01 00:00:00.123456789 +0000"
new(){ rm -rf $W/r; g init -q -b main $W/r; cd $W/r; g config core.trustctime $T; g config core.checkStat $C; }
age(){ touch -d "$OLD" "$@"; g update-index -q --refresh; }  # the files are older than the index
moved(){ sleep $GAP
 case $1 in
 edited) echo "$2" > f; touch -d "$OLD" f;;          # other text of the same size, the time put back
 replaced) echo "$2" > f.new; touch -d "$OLD" f.new; mv f.new f;;  # the same by another file moved in its place
 linked) ln f ../link.$$; rm ../link.$$;;            # the same text, only the change time moved
 copied) cp -p f f.new; mv f.new f;;                 # the same text in another file
 esac; }
say(){ echo "exit $1, f: $(cat f 2>/dev/null)$(g ls-files -s f | grep -q . || echo ' (not in the index)'), HEAD $(g log -1 --format=%s 2>/dev/null)$( [ -s $W/err ] && echo ", said: $(grep -v '^hint' $W/err | tr '\n\t' '  ')")"; }
run(){ # command, what happened to f
 new; echo base>f; echo k>k; g add -A; g commit -qm base; g switch -qc side; echo side>f; echo s>k; g commit -qam side; g switch -q main
 case $1 in
 merge|pick) echo m>m; g add m; g commit -qm main; age f; moved $2 mine; if [ $1 = merge ]; then g merge -q --no-edit side >$W/err 2>&1; else g cherry-pick side >/dev/null 2>$W/err; fi;;
 fast-forward) age f; moved $2 mine; g merge -q side >$W/err 2>&1;;
 switch) age f; moved $2 mine; g switch -q side 2>$W/err;;
 stash) echo side>f; g stash -q; age f; moved $2 mine; g stash apply -q >$W/err 2>&1;;
 merge-abort|pick-abort|pick-skip) echo x>k; g commit -qam main
   if [ $1 = merge-abort ]; then g merge side >/dev/null 2>&1; else g cherry-pick side >/dev/null 2>&1; fi
   age f; moved $2 mine
   case $1 in merge-abort) g merge --abort 2>$W/err;; pick-abort) g cherry-pick --abort 2>$W/err;; pick-skip) g cherry-pick --skip 2>$W/err;; esac;;
 esac; r=$?; echo "$1, $2: $(say $r)"; }
for GAP in ${GAPS:-1.1}; do for T in true false; do for C in default minimal; do echo "## core.trustctime=$T core.checkStat=$C"
for a in merge fast-forward pick switch stash merge-abort pick-abort pick-skip; do for w in edited replaced linked copied; do run $a $w; done; done; done; done; done
```
