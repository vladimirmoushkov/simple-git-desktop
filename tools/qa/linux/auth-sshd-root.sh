#!/bin/sh
# Starts a local sshd for the simulated SSH tests: 127.0.0.1:2222 only, keys only, inside the QA container.
set -e
ssh-keygen -A >/dev/null
mkdir -p /run/sshd
/usr/sbin/sshd -p 2222 -o ListenAddress=127.0.0.1 -o PasswordAuthentication=no -o KbdInteractiveAuthentication=no \
  -o PubkeyAuthentication=yes -E /evidence/sshd.log
echo "sshd started on 127.0.0.1:2222"
