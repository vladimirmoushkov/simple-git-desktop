#!/bin/sh
# windows-path.sh <repro.exe> <new work folder>: defect A
set -u
exe="$1"; w="$2"; g=/d/dev/sgd-wt/tools/mingit-2.56.1/cmd/git.exe
export GIT_CONFIG_GLOBAL="$w/gitconfig" GIT_CONFIG_NOSYSTEM=1 GIT_CEILING_DIRECTORIES="$w" HOME="$w/home" USERPROFILE="$w/home"
mkdir "$w" "$w/home" || exit 1; printf "[user]\n\tname = Ada Example\n\temail = ada@example.com\n" > "$w/gitconfig"
echo "=== path"
"$g" init -q -b main --ref-format=reftable "$w/bücher"; "$g" -C "$w/bücher" commit -q --allow-empty -m one
"$g" -C "$w/bücher" for-each-ref; "$g" -C "$w/bücher" symbolic-ref HEAD
( cd "$w" && "$exe" path )
echo "-- after"; "$g" -C "$w/bücher" for-each-ref; "$g" -C "$w/bücher" symbolic-ref HEAD; "$g" -C "$w/bücher" log --oneline; ls "$w/bücher/.git/reftable"
