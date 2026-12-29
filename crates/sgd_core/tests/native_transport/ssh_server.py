#!/usr/bin/env python3
"""Disposable SSH server that serves Git over `exec` channels, for the native_transport prototype tests (harness
side, never the product). Listens on 127.0.0.1 only; needs paramiko.

  python -I ssh_server.py --git <git> --root <dir> --host-key <openssh private key> --authorized <public key file>...
                          [--log FILE] [--password PASSWORD]

Prints `READY <port>` once it listens. Only public-key authentication is offered, and with --password also that password and a
question (keyboard-interactive) that no answer satisfies. A command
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
import time

import paramiko

# (nothing is written beside the sources)
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import smart_packets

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
        self.jumps = {}

    def check_channel_request(self, kind, chanid):
        return paramiko.OPEN_SUCCEEDED if kind == "session" else paramiko.OPEN_FAILED_ADMINISTRATIVELY_PROHIBITED

    def check_channel_direct_tcpip_request(self, chanid, origin, destination):
        # a jump host (`ssh -W`): to this machine only
        if destination[0] != "127.0.0.1":
            return paramiko.OPEN_FAILED_ADMINISTRATIVELY_PROHIBITED
        log(f"jump to {destination[1]}")
        self.jumps[chanid] = destination
        return paramiko.OPEN_SUCCEEDED

    def get_allowed_auths(self, username):
        return "publickey" if ARGS.password is None else "publickey,password,keyboard-interactive"

    def check_auth_password(self, username, password):
        ok = ARGS.password is not None and password == ARGS.password
        log(f"password {username} {'ok' if ok else 'empty' if not password else 'wrong'}")
        return paramiko.AUTH_SUCCESSFUL if ok else paramiko.AUTH_FAILED

    def check_auth_interactive(self, username, submethods):
        if ARGS.password is None:
            return paramiko.AUTH_FAILED
        log(f"interactive {username}")
        return paramiko.InteractiveQuery("", "", ("Code: ", False))

    def check_auth_interactive_response(self, responses):
        log(f"answer {'empty' if not any(responses) else 'given'}")
        return paramiko.AUTH_FAILED

    def check_auth_publickey(self, username, key):
        ok = (key.get_name(), key.get_base64()) in self.authorized
        # the fingerprint (OpenSSH's SHA256 form) of every key offered, so a test can check exactly which keys were tried
        digest = base64.b64encode(hashlib.sha256(key.asbytes()).digest()).decode().rstrip("=")
        log(f"auth {username} {key.get_name()} {'ok' if ok else 'rejected'} SHA256:{digest}")
        return paramiko.AUTH_SUCCESSFUL if ok else paramiko.AUTH_FAILED

    def check_channel_exec_request(self, channel, command):
        threading.Thread(target=run_command, args=(channel, command.decode("utf-8")), daemon=True).start()
        return True


def jump(channel, destination):
    target = socket.create_connection(destination)

    def back():
        try:
            for chunk in iter(lambda: target.recv(65536), b""):
                channel.sendall(chunk)
        except Exception:
            pass
        channel.close()

    threading.Thread(target=back, daemon=True).start()
    try:
        for chunk in iter(lambda: channel.recv(65536), b""):
            target.sendall(chunk)
        target.shutdown(socket.SHUT_WR)
    except Exception:
        pass


def stall_in_the_answer(channel, answer):
    """Sends what Git answers, packet by packet, to the place in the pack that is asked for (or into the list of references)."""
    sent, listed = 0, False
    for packet in iter(lambda: smart_packets.read_packet(answer), b""):
        kind, part = smart_packets.kind_of(packet), len(packet)
        if not listed and ARGS.stall_early:
            part = len(packet) // 2
        elif listed and sent >= ARGS.stall_after and smart_packets.begins_the_pack(packet):
            part = smart_packets.part_of(packet, ARGS.stall_place)
        else:
            # (the first flush ends the list of references)
            listed = listed or kind == "flush"
            sent += part
            channel.sendall(packet)
            continue
        if part:
            channel.sendall(packet[:part])
        log(f"STALL at byte {sent + part} of what upload-pack says, {smart_packets.say(packet, part)}")
        return threading.Event().wait()
    log("END: there was no such place in the answer")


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
    if ARGS.stall_at == "request":
        log("STALL request")
        # (a channel nobody holds is closed)
        return threading.Event().wait()
    proc = subprocess.Popen([ARGS.git, services[words[0]], path], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    stalled = ARGS.stall_at == "middle"

    def feed():
        try:
            if stalled and services[words[0]] == "receive-pack":
                # the first bytes of what a push sends, and then nothing more is taken from the channel
                proc.stdin.write(channel.recv(1024))
                log("STALL middle")
                return threading.Event().wait()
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
    if stalled and services[words[0]] == "upload-pack":
        return stall_in_the_answer(channel, proc.stdout)
    for chunk in iter(lambda: proc.stdout.read1(65536), b""):
        channel.sendall(chunk)
    code = proc.wait()
    # (a test keeps the session open until it has done what it needs it for, but not for ever)
    until = time.monotonic() + 60
    while os.path.exists(os.path.join(path, "hold")) and time.monotonic() < until:
        time.sleep(0.02)
    log(f"exit {code}")
    channel.send_exit_status(code)
    channel.shutdown_write()
    channel.close()


def serve(client, host_key, authorized):
    sizes = {"default_window_size": ARGS.window, "default_max_packet_size": 4096} if ARGS.window else {}
    transport = paramiko.Transport(client, **sizes)
    transport.add_server_key(host_key)
    # RFC 4253 picks the client's first algorithm the server also knows; paramiko picks by its own order, which breaks
    # clients (libssh2) that list another algorithm first. One common algorithm leaves no choice.
    if ARGS.kex:
        transport.get_security_options().kex = tuple(ARGS.kex.split(","))
    try:
        server = Server(authorized)
        transport.start_server(server=server)
        try:
            log(f"kex {type(getattr(transport, 'kex_engine', None)).__name__} hostkey {getattr(transport, 'host_key_type', '?')}")
        except Exception:
            pass
        while transport.is_active():
            channel = transport.accept(1)
            if channel is not None and channel.chanid in server.jumps:
                threading.Thread(target=jump, args=(channel, server.jumps[channel.chanid]), daemon=True).start()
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
    p.add_argument("--password")
    p.add_argument("--stall-at", choices=["request", "middle"],
                   help="say nothing more after the command, or in the middle of the pack (logged as STALL)")
    p.add_argument("--stall-early", action="store_true", help="with middle: already in the list of references")
    p.add_argument("--stall-place", choices=smart_packets.PLACES, default="inside", help="with middle: where in the pack")
    p.add_argument("--stall-after", type=int, default=0, help="with middle: not before so many bytes went")
    p.add_argument("--window", type=int, help="bytes the client may send before the server has to ask for more")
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
