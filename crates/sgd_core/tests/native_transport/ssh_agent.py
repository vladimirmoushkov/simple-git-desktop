#!/usr/bin/env python3
"""A fake SSH agent for the transport tests (harness side, never the product). Windows only: it listens on a named pipe of
its own (libssh2 on Windows reads the address from SSH_AUTH_SOCK) and holds the private keys it is given, so that a test
can see which keys the client asks about and signs with. It never talks to, or looks for, any other agent.

  python ssh_agent.py --pipe <name> --key <openssh private key file>... [--log FILE] [--fail-list]

--fail-list: the agent answers the list request with SSH_AGENT_FAILURE (it connects, but cannot list its keys).

Prints `READY` once the pipe exists. Speaks the agent protocol's two requests: SSH2_AGENTC_REQUEST_IDENTITIES and
SSH2_AGENTC_SIGN_REQUEST. Every request is appended to --log: `list`, `sign SHA256:<fingerprint of the key asked>`.
The process ends when its stdin does (the test that started it holds it).
"""
import argparse
import base64
import ctypes
import hashlib
import os
import struct
import sys
import threading
from ctypes import wintypes

import paramiko

PIPE_ACCESS_DUPLEX = 3
PIPE_TYPE_BYTE, PIPE_READMODE_BYTE, PIPE_WAIT = 0, 0, 0
PIPE_UNLIMITED_INSTANCES = 255
INVALID = ctypes.c_void_p(-1).value
ERROR_PIPE_CONNECTED = 535

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
kernel32.CreateNamedPipeW.restype = wintypes.HANDLE
kernel32.CreateNamedPipeW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.DWORD, wintypes.DWORD,
                                      wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID]
kernel32.ConnectNamedPipe.argtypes = [wintypes.HANDLE, wintypes.LPVOID]
kernel32.ReadFile.argtypes = [wintypes.HANDLE, wintypes.LPVOID, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD), wintypes.LPVOID]
kernel32.WriteFile.argtypes = [wintypes.HANDLE, wintypes.LPCVOID, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD), wintypes.LPVOID]
kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
kernel32.DisconnectNamedPipe.argtypes = [wintypes.HANDLE]
kernel32.FlushFileBuffers.argtypes = [wintypes.HANDLE]

ARGS = None
LOCK = threading.Lock()
KEYS = []  # (blob, comment, paramiko key)


def log(line):
    if ARGS.log:
        with LOCK, open(ARGS.log, "a", encoding="utf-8") as f:
            f.write(line + "\n")


def fingerprint(blob):
    return "SHA256:" + base64.b64encode(hashlib.sha256(blob).digest()).decode().rstrip("=")


def load_key(path, password=None):
    for cls in (paramiko.Ed25519Key, paramiko.RSAKey, paramiko.ECDSAKey):
        try:
            return cls.from_private_key_file(path, password)
        except Exception:
            continue
    raise SystemExit(f"cannot load {path}")


def read_exact(handle, count):
    data = b""
    while len(data) < count:
        buffer = ctypes.create_string_buffer(count - len(data))
        got = wintypes.DWORD(0)
        if not kernel32.ReadFile(handle, buffer, count - len(data), ctypes.byref(got), None) or got.value == 0:
            return None
        data += buffer.raw[: got.value]
    return data


def write_all(handle, data):
    written = wintypes.DWORD(0)
    kernel32.WriteFile(handle, data, len(data), ctypes.byref(written), None)
    kernel32.FlushFileBuffers(handle)


def string(data):
    return struct.pack(">I", len(data)) + data


def reply(handle, payload):
    write_all(handle, struct.pack(">I", len(payload)) + payload)


def handle_request(handle, message):
    kind = message[0]
    if kind == 11:  # SSH2_AGENTC_REQUEST_IDENTITIES
        log("list")
        if ARGS.fail_list:
            reply(handle, bytes([5]))
            return
        body = struct.pack(">I", len(KEYS))
        for blob, comment, _ in KEYS:
            body += string(blob) + string(comment.encode())
        reply(handle, bytes([12]) + body)
    elif kind == 13:  # SSH2_AGENTC_SIGN_REQUEST
        (length,) = struct.unpack(">I", message[1:5])
        blob = message[5 : 5 + length]
        offset = 5 + length
        (dlen,) = struct.unpack(">I", message[offset : offset + 4])
        data = message[offset + 4 : offset + 4 + dlen]
        log(f"sign {fingerprint(blob)}")
        for known, _, key in KEYS:
            if known == blob:
                signature = key.sign_ssh_data(data).asbytes()
                reply(handle, bytes([14]) + string(signature))
                return
        reply(handle, bytes([5]))  # SSH_AGENT_FAILURE
    else:
        reply(handle, bytes([5]))


def serve(handle):
    try:
        while True:
            header = read_exact(handle, 4)
            if header is None:
                break
            (length,) = struct.unpack(">I", header)
            message = read_exact(handle, length) if length else b""
            if message is None or not message:
                break
            handle_request(handle, message)
    finally:
        kernel32.DisconnectNamedPipe(handle)
        kernel32.CloseHandle(handle)


def new_pipe(path):
    return kernel32.CreateNamedPipeW(path, PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                                     PIPE_UNLIMITED_INSTANCES, 65536, 65536, 0, None)


def watch_parent():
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
    p.add_argument("--pipe", required=True)
    p.add_argument("--key", nargs="+", required=True)
    p.add_argument("--log")
    p.add_argument("--fail-list", action="store_true")
    p.add_argument("--passphrase", help="the passphrase of the keys that have one")
    ARGS = p.parse_args()
    for path in ARGS.key:
        key = load_key(path, ARGS.passphrase)
        KEYS.append((key.asbytes(), os.path.basename(path), key))
    watch_parent()
    path = "\\\\.\\pipe\\" + ARGS.pipe
    handle = new_pipe(path)
    if handle in (None, INVALID):
        print("FAILED could not make the pipe", flush=True)
        sys.exit(1)
    print("READY", flush=True)
    while True:
        connected = kernel32.ConnectNamedPipe(handle, None) or ctypes.get_last_error() == ERROR_PIPE_CONNECTED
        current = handle
        handle = new_pipe(path)
        if connected:
            threading.Thread(target=serve, args=(current,), daemon=True).start()
        else:
            kernel32.CloseHandle(current)


if __name__ == "__main__":
    main()
