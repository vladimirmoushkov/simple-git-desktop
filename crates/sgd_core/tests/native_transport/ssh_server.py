#!/usr/bin/env python3
"""Disposable SSH server that serves Git over `exec` channels, for the native_transport prototype tests (harness
side, never the product). Listens on 127.0.0.1 only; needs paramiko.

  python -I ssh_server.py --git <git> --root <dir> --host-key <openssh private key> --authorized <public key file>...
                          [--log FILE]

Prints `READY <port>` once it listens. Only public-key authentication is offered. A command
`git-upload-pack '<path>'` or `git-receive-pack '<path>'` runs `git upload-pack|receive-pack <root><path>` and the
channel is bridged to the process. Every authentication attempt and command is appended to --log.
"""
import argparse
import base64
import hashlib
import os
import shlex
import socket
import subprocess
import sys
import threading

import paramiko

ARGS = None
LOCK = threading.Lock()


def log(line):
    if ARGS.log:
        with LOCK, open(ARGS.log, "a", encoding="utf-8") as f:
            f.write(line + "\n")


def load_key(path):
    for cls in (paramiko.Ed25519Key, paramiko.RSAKey, paramiko.ECDSAKey):
        try:
            return cls.from_private_key_file(path)
        except Exception:
            continue
    raise SystemExit(f"cannot load {path}")


def load_public(path):
    with open(path, encoding="utf-8") as f:
        parts = f.read().split()
    return parts[0], parts[1]  # type, base64


class Server(paramiko.ServerInterface):
    def __init__(self, authorized):
        self.authorized = authorized

    def check_channel_request(self, kind, chanid):
        return paramiko.OPEN_SUCCEEDED if kind == "session" else paramiko.OPEN_FAILED_ADMINISTRATIVELY_PROHIBITED

    def get_allowed_auths(self, username):
        return "publickey"

    def check_auth_publickey(self, username, key):
        ok = (key.get_name(), key.get_base64()) in self.authorized
        # the fingerprint (OpenSSH's SHA256 form) of every key offered, so a test can check exactly which keys were tried
        digest = base64.b64encode(hashlib.sha256(key.asbytes()).digest()).decode().rstrip("=")
        log(f"auth {username} {key.get_name()} {'ok' if ok else 'rejected'} SHA256:{digest}")
        return paramiko.AUTH_SUCCESSFUL if ok else paramiko.AUTH_FAILED

    def check_channel_exec_request(self, channel, command):
        threading.Thread(target=run_command, args=(channel, command.decode("utf-8")), daemon=True).start()
        return True


def run_command(channel, command):
    log(f"exec {command}")
    words = shlex.split(command)
    services = {"git-upload-pack": "upload-pack", "git-receive-pack": "receive-pack"}
    if len(words) != 2 or words[0] not in services:
        channel.send_stderr(b"unsupported command\n")
        channel.send_exit_status(1)
        channel.close()
        return
    path = ARGS.root.rstrip("/\\") + "/" + words[1].lstrip("/")
    proc = subprocess.Popen([ARGS.git, services[words[0]], path], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def feed():
        try:
            while True:
                data = channel.recv(65536)
                if not data:
                    break
                proc.stdin.write(data)
                proc.stdin.flush()
        except Exception:
            pass
        finally:
            try:
                proc.stdin.close()
            except Exception:
                pass

    def errors():
        for chunk in iter(lambda: proc.stderr.read1(4096), b""):
            try:
                channel.send_stderr(chunk)
            except Exception:
                break

    threading.Thread(target=feed, daemon=True).start()
    threading.Thread(target=errors, daemon=True).start()
    for chunk in iter(lambda: proc.stdout.read1(65536), b""):
        channel.sendall(chunk)
    code = proc.wait()
    log(f"exit {code}")
    channel.send_exit_status(code)
    channel.shutdown_write()
    channel.close()


def serve(client, host_key, authorized):
    transport = paramiko.Transport(client)
    transport.add_server_key(host_key)
    # RFC 4253 picks the client's first algorithm the server also knows; paramiko picks by its own order, which breaks
    # clients (libssh2) that list another algorithm first. One common algorithm leaves no choice.
    if ARGS.kex:
        transport.get_security_options().kex = tuple(ARGS.kex.split(","))
    try:
        transport.start_server(server=Server(authorized))
        try:
            log(f"kex {type(getattr(transport, 'kex_engine', None)).__name__} hostkey {getattr(transport, 'host_key_type', '?')}")
        except Exception:
            pass
        transport.join()
    except Exception as error:
        log(f"transport error {error}")


def watch_parent():
    """Exit when the test process that started this server ends (it holds our stdin)."""
    def run():
        try:
            while sys.stdin.buffer.read(1024):
                pass
        finally:
            os._exit(0)
    threading.Thread(target=run, daemon=True).start()


def main():
    global ARGS
    p = argparse.ArgumentParser()
    p.add_argument("--git", required=True)
    p.add_argument("--root", required=True)
    p.add_argument("--host-key", required=True)
    p.add_argument("--authorized", nargs="+", required=True)
    p.add_argument("--log")
    p.add_argument("--kex", help="comma-separated kex list to pin (default: paramiko's own)")
    ARGS = p.parse_args()
    if ARGS.log:
        paramiko.util.log_to_file(ARGS.log + ".paramiko", level="DEBUG")
    watch_parent()
    host_key = load_key(ARGS.host_key)
    authorized = {load_public(path) for path in ARGS.authorized}
    listener = socket.socket()
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", 0))
    listener.listen(16)
    print(f"READY {listener.getsockname()[1]}", flush=True)
    while True:
        client, _ = listener.accept()
        threading.Thread(target=serve, args=(client, host_key, authorized), daemon=True).start()


if __name__ == "__main__":
    main()
    sys.exit(0)
