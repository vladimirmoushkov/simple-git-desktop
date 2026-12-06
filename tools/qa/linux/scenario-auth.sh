#!/bin/bash
# Simulated authentication (container loopback only, nothing leaves the container):
#  - HTTP: tools/qa/linux/http-git-server.py (git http-backend behind basic auth) on 127.0.0.1:8080, credentials
#    through credential.helper=store, then through an askpass script; wrong and missing credentials;
#  - SSH: a local sshd on 127.0.0.1:2222 (started as root by this script's caller: auth-sshd-root.sh) with a
#    generated key used as a key file and through ssh-agent; missing key and empty agent.
# The app runs with Git defaults; every result is compared with Git.
#   docker exec -u root <c> bash /qa/auth-sshd-root.sh; docker exec -u qa <c> bash /qa/scenario-auth.sh
. /qa/lib.sh
RESULTS=/evidence/results-auth.txt; : >"$RESULTS"
gitsetup
export SETTINGS=/home/qa/settings-auth.json; rm -f "$SETTINGS"
rm -rf ~/srv ~/a ~/.git-credentials; mkdir -p ~/srv ~/a
git init -q --bare ~/srv/repo.git; git -C ~/srv/repo.git config http.receivepack true
git clone -q ~/srv/repo.git ~/a/seed 2>/dev/null; (cd ~/a/seed; echo one >one.txt; git add .; git commit -qm "server first"; git push -q origin main 2>/dev/null)
srv() { git -C ~/srv/repo.git rev-parse main; }
python3 /qa/http-git-server.py ~/srv 8080 qa s3cret /evidence/http-server.log & echo $! >/tmp/http.pid
sleep 1
URL=http://127.0.0.1:8080/repo.git
GOOD=http://qa:s3cret@127.0.0.1:8080/repo.git
check "A-http-server: anonymous ls-remote is refused (401)" "refused" "$(GIT_TERMINAL_PROMPT=0 git ls-remote $URL >/dev/null 2>&1 && echo allowed || echo refused)"
git config --global credential.helper store
printf 'http://qa:s3cret@127.0.0.1:8080\n' >~/.git-credentials; chmod 600 ~/.git-credentials
git clone -q $GOOD ~/a/cli 2>/dev/null
# The CLI twin must never write to the credential store (an empty helper resets the list for this repository).
git -C ~/a/cli config credential.helper ""
git init -q ~/a/base; (cd ~/a/base; echo b >b.txt; git add .; git commit -qm base)
launch ~/a/base; waitwin || exit 1

# --- HTTP clone through the app (credential helper store)
key ctrl+shift+r; sleep 1.5; click 70 184; sleep 2
typetext "$URL"; click 618 398; key ctrl+a; typetext /home/qa/a/hclone; sleep 0.5; shot au-01-clone-dialog; key Return; sleep 10
shot au-02-cloned
check "A-http-clone: clone over HTTP basic auth (credential store)" "$(srv)" "$(git -C ~/a/hclone rev-parse HEAD 2>/dev/null)"
# --- fetch, pull, push
(cd ~/a/cli; echo two >two.txt; git add .; git commit -qm "server second"; git push -q $GOOD main 2>/dev/null)
key ctrl+shift+f; sleep 6
check "A-http-fetch: fetch updates origin/main" "$(srv)" "$(git -C ~/a/hclone rev-parse origin/main)"
key ctrl+shift+l; sleep 6
check "A-http-pull: pull fast-forwards" "$(srv)" "$(git -C ~/a/hclone rev-parse HEAD)"
(cd ~/a/hclone; echo local >local.txt; git add .; git commit -qm "local over http")
key F5; sleep 3; key ctrl+shift+p; sleep 6
check "A-http-push: push updates the server" "$(git -C ~/a/hclone rev-parse HEAD)" "$(srv)"
shot au-03-pushed

# --- wrong password: fetch and push must fail clearly and change nothing
printf 'http://qa:WRONG@127.0.0.1:8080\n' >~/.git-credentials
(cd ~/a/cli; git pull -q $GOOD main 2>/dev/null; echo three >three.txt; git add .; git commit -qm "server third"; git push -q $GOOD main 2>/dev/null)
before_origin=$(git -C ~/a/hclone rev-parse origin/main); before_refs=$(git -C ~/a/hclone for-each-ref | sha256sum)
key ctrl+shift+f; sleep 8; shot au-04-wrong-password-fetch
check "A-http-wrong-fetch-refs: refs unchanged after a refused fetch" "$before_refs" "$(git -C ~/a/hclone for-each-ref | sha256sum)"
(cd ~/a/hclone; echo l2 >l2.txt; git add .; git commit -qm "local 2")
server_before=$(srv); key F5; sleep 3; key ctrl+shift+p; sleep 8; shot au-05-wrong-password-push
check "A-http-wrong-push-server: server unchanged after a refused push" "$server_before" "$(srv)"
note "credential file after the refusals: $(cat ~/.git-credentials 2>/dev/null | sed 's/:[^:@]*@/:***@/' | tr '\n' ' ') (store erases a rejected credential)"
# --- no credential at all (no terminal to prompt on)
rm -f ~/.git-credentials
t0=$(date +%s); key ctrl+shift+f; sleep 10; shot au-06-no-credentials-fetch
note "no-credential fetch: app $(appalive && echo alive || echo NOT RUNNING) after $(( $(date +%s) - t0 )) s"
# --- askpass script instead of a stored credential
printf '#!/bin/sh\ncase "$1" in *sername*) echo qa ;; *) echo s3cret ;; esac\n' >~/askpass.sh; chmod +x ~/askpass.sh
git config --global core.askPass /home/qa/askpass.sh; git config --global --unset credential.helper
key ctrl+shift+f; sleep 6
check "A-http-askpass-fetch: fetch with core.askPass" "$(srv)" "$(git -C ~/a/hclone rev-parse origin/main)"
shot au-07-askpass-fetch
git config --global --unset core.askPass
kill "$(cat /tmp/http.pid)"

# ---------------------------------------------------------------- SSH (sshd started by auth-sshd-root.sh)
mkdir -p ~/.ssh; chmod 700 ~/.ssh
rm -f ~/.ssh/qa_key* ~/.ssh/agent_key*
ssh-keygen -q -t ed25519 -N "" -C qa-key-file -f ~/.ssh/qa_key; ssh-keygen -q -t ed25519 -N "" -C qa-agent -f ~/.ssh/agent_key
cat ~/.ssh/qa_key.pub ~/.ssh/agent_key.pub >~/.ssh/authorized_keys; chmod 600 ~/.ssh/authorized_keys
cat >~/.ssh/config <<'EOF'
Host qa-keyfile
  HostName 127.0.0.1
  Port 2222
  User qa
  IdentityFile ~/.ssh/qa_key
  IdentitiesOnly yes
  StrictHostKeyChecking accept-new
  UserKnownHostsFile ~/.ssh/known_hosts
Host qa-agent
  HostName 127.0.0.1
  Port 2222
  User qa
  IdentityFile none
  StrictHostKeyChecking accept-new
  UserKnownHostsFile ~/.ssh/known_hosts
EOF
chmod 600 ~/.ssh/config
check "A-ssh-server: sshd answers with the key file" "ok" "$(ssh -o BatchMode=yes qa-keyfile true 2>/dev/null && echo ok || echo fail)"
# key file through Git defaults (ssh config)
stopapp; launch ~/a/base; waitwin
key ctrl+shift+r; sleep 1.5; click 70 230; sleep 2
typetext "qa-keyfile:/home/qa/srv/repo.git"; click 618 398; key ctrl+a; typetext /home/qa/a/sclone; key Return; sleep 10
shot au-08-ssh-keyfile-cloned
check "A-ssh-keyfile-clone: clone over SSH with a key file" "$(srv)" "$(git -C ~/a/sclone rev-parse HEAD 2>/dev/null)"
(cd ~/a/sclone; echo s >s.txt; git add .; git commit -qm "local over ssh"); key F5; sleep 3; key ctrl+shift+p; sleep 6
check "A-ssh-keyfile-push: push over SSH" "$(git -C ~/a/sclone rev-parse HEAD)" "$(srv)"
mv ~/.ssh/qa_key ~/.ssh/qa_key.away
refs=$(git -C ~/a/sclone for-each-ref | sha256sum); key ctrl+shift+f; sleep 8; shot au-09-ssh-missing-key
check "A-ssh-missing-key-refs: refs unchanged when the key file is missing" "$refs" "$(git -C ~/a/sclone for-each-ref | sha256sum)"
mv ~/.ssh/qa_key.away ~/.ssh/qa_key
# agent
eval "$(ssh-agent -s)" >/dev/null; ssh-add -q ~/.ssh/agent_key
stopapp; launch ~/a/base; waitwin
key ctrl+shift+r; sleep 1.5; click 70 276; sleep 2; shot au-10-flyout-clone
typetext "qa-agent:/home/qa/srv/repo.git"; click 618 398; key ctrl+a; typetext /home/qa/a/aclone; key Return; sleep 10
shot au-11-ssh-agent-cloned
check "A-ssh-agent-clone: clone over SSH through ssh-agent" "$(srv)" "$(git -C ~/a/aclone rev-parse HEAD 2>/dev/null)"
ssh-add -q -D
(cd ~/a/cli; git pull -q $GOOD main 2>/dev/null; echo four >four.txt; git add .; git commit -qm "server fourth"; git push -q $GOOD main 2>/dev/null)
refs=$(git -C ~/a/aclone for-each-ref | sha256sum); key ctrl+shift+f; sleep 8; shot au-12-ssh-agent-empty
check "A-ssh-agent-empty-refs: refs unchanged with an empty agent" "$refs" "$(git -C ~/a/aclone for-each-ref | sha256sum)"
checktrue "A-alive: app running" appalive
ssh-agent -k >/dev/null
