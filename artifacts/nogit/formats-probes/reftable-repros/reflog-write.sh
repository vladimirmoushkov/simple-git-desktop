#!/bin/sh
# reflog-write.sh <repro.exe> <new work folder>: git_reflog_write and the update indices
set -u
exe="$1"; w="$2"; g=/d/dev/sgd-wt/tools/mingit-2.56.1/cmd/git.exe
export GIT_CONFIG_GLOBAL="$w/gitconfig" GIT_CONFIG_NOSYSTEM=1 GIT_CEILING_DIRECTORIES="$w" HOME="$w/home" USERPROFILE="$w/home"
mkdir "$w" "$w/home" || exit 1; printf "[user]\n\tname = Ada Example\n\temail = ada@example.com\n" > "$w/gitconfig"; r="$w/repo"
"$g" init -q -b main --ref-format=reftable "$r"; "$g" -C "$r" commit -q --allow-empty -m one; "$g" -C "$r" branch topic
for i in 1 2 3 4 5 6 7 8; do "$g" -C "$r" branch b$i; done
"$g" -C "$r" commit -q --allow-empty -m two
( cd "$w" && "$exe" reflog ); cat "$r/.git/reftable/tables.list"
for i in 1 2 3 4 5 6 7; do "$g" -C "$r" commit -q --allow-empty -m "later $i"; echo "commit exit $?"; done 2>&1 | sort | uniq -c
"$g" -C "$r" log --format=%s | tr '\n' ','; echo; "$g" -C "$r" reflog HEAD --format='%gs' | tr '\n' ','; echo
"$g" -C "$r" reflog topic --format='%gs'; "$g" -C "$r" pack-refs; echo "pack-refs $?"; "$g" -C "$r" refs verify; echo "verify $?"; cat "$r/.git/reftable/tables.list"
