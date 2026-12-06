#!/bin/bash
# Content: Unicode paths (Cyrillic, CJK, emoji, combining marks), spaces, case-only names, very long paths,
# CRLF/LF/mixed line endings and the whitespace toggle, binary, a 12,000-character line, no trailing newline, an empty
# file, an executable-bit change, symlinks. Real window + xdotool; lists and the commit compared with Git.
#   docker exec -u qa <container> bash /qa/scenario-content.sh <label>
. /qa/lib.sh
label=${1:-base}
RESULTS=/evidence/results-content-$label.txt; : >"$RESULTS"
gitsetup
rm -rf ~/c && mkdir -p ~/c && cd ~/c && git init -q w && cd w
note "fonts (fc-list families): $(fc-list : family | sort -u | tr '\n' ';' | head -c 400)"
printf 'one\r\ntwo\r\nthree\r\n' >crlf.txt
printf 'one\ntwo\nthree\n' >lf-to-crlf.txt
printf 'one\r\ntwo\nthree\r\n' >mixed.txt
head -c 65536 /dev/urandom >binary.bin
python3 -c "print('A' * 6000 + 'MIDDLE' + 'B' * 6000)" >longline.txt
printf 'no newline at end' >nonl.txt
echo script >tool.sh
echo target-a >target-a.txt; echo target-b >target-b.txt; ln -s target-a.txt link.txt
echo lower >case.txt
deep=$(printf 'd%.0s/' $(seq 1 1) ); long="very-long-directory-name-$(printf 'x%.0s' $(seq 1 60))"
mkdir -p "$long/$long/$long"; echo deep >"$long/$long/$long/file-with-a-long-name-$(printf 'y%.0s' $(seq 1 40)).txt"
git add -A; git commit -qm "base content"
# changes
printf 'one\r\nTWO\r\nthree\r\n' >crlf.txt
printf 'one\r\ntwo\r\nthree\r\n' >lf-to-crlf.txt
printf 'one\r\ntwo changed\nthree\r\n' >mixed.txt
head -c 65536 /dev/urandom >binary.bin
python3 -c "print('A' * 6000 + 'CHANGED' + 'B' * 6000)" >longline.txt
printf 'no newline at end, edited' >nonl.txt
chmod +x tool.sh
ln -sfn target-b.txt link.txt; ln -s target-a.txt new-link.txt
echo upper >Case.txt
: >empty.txt
printf 'Привет, мир\nКириллица\n' >"Кириллица файл.txt"
printf '漢字かなカナ 한국어\n' >"漢字ファイル.txt"
printf 'emoji 😀🚀 text\n' >"emoji 😀 file.txt"
printf 'cafe\xcc\x81 combining\n' >"$(printf 'cafe\xcc\x81 combining.txt')"
mkdir -p "dir with spaces"; echo spaced >"dir with spaces/a b  c.txt"
echo "deep edit" >>"$long/$long/$long/file-with-a-long-name-$(printf 'y%.0s' $(seq 1 40)).txt"
cp -a ~/c/w ~/c/twin
git status --porcelain=v1 -z | tr '\0' '\n' >/evidence/content-$label-git-status.txt
n_git=$(git status --porcelain | wc -l)
note "git status lists $n_git entries; longest path $(git status --porcelain -uall | awk '{print length($0)-3}' | sort -n | tail -1) characters"

launch ~/c/w; waitwin || exit 1; key ctrl+1; sleep 2
shot ct-$label-00-list
for i in $(seq 0 $((n_git - 1))); do
  click 120 $((149 + 26 * i)); sleep 2.2; shot "ct-$label-row$(printf %02d "$i")"
done
# whitespace toggle on the CRLF-only change (lf-to-crlf.txt): find its row
row=3   # the app lists modified files first, then untracked, each by name: lf-to-crlf.txt is the third row
note "rows: lf-to-crlf.txt 3, longline.txt 5 (see ct-$label-00-list)"
click 120 $((149 + 26 * (row - 1))); sleep 2; shot ct-$label-ws-off
click 1072 88; sleep 2.5; shot ct-$label-ws-on; click 1072 88; sleep 1
# long line: End inside the diff scrolls to the end of the line
row=5
click 120 $((149 + 26 * (row - 1))); sleep 2; click 1000 118; key End; sleep 1.5; shot ct-$label-longline-end
# stage all and commit, compared with git add -A + git commit on the twin
click 343 121; sleep 4
git -C ~/c/twin add -A
check "C-$label-stage-all: index = git add -A (all content kinds)" "$(index_of ~/c/twin)" "$(index_of ~/c/w)"
click 190 708; typetext "content commit"; key ctrl+Return; sleep 5
git -C ~/c/twin commit -qm "content commit"
check "C-$label-commit-tree: tree = git commit on the twin" "$(git -C ~/c/twin rev-parse HEAD^{tree})" "$(git -C ~/c/w rev-parse HEAD^{tree})"
check "C-$label-modes: exec bit and symlinks committed" "$(git -C ~/c/twin ls-tree -r HEAD | awk '{print $1, $4}' | grep -E '^(100755|120000)' | sort | tr '\n' ';')" \
  "$(git -C ~/c/w ls-tree -r HEAD | awk '{print $1, $4}' | grep -E '^(100755|120000)' | sort | tr '\n' ';')"
key ctrl+2; sleep 3; shot ct-$label-history-files
checktrue "C-$label-alive: app running" appalive
