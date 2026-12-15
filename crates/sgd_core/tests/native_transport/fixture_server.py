#!/usr/bin/env python3
"""Tiny single-purpose HTTP(S) servers for the G2 tests of the network engine (harness side, never the product).

They answer the way a bad or odd server does, which Git's `http-backend` never will. Every one listens on 127.0.0.1
only, runs in its own process and ends when the test process that started it ends (it holds our stdin).

  python -I fixture_server.py --mode <mode> --root <dir> --log <file> [options]

Modes
  negotiate   every request gets `401` with `WWW-Authenticate: Negotiate` (and nothing else).
  basic       every request gets `401` with `WWW-Authenticate: Basic`, then the connection is closed.
  redirect    every request gets a `301` to --to (an absolute address; `{path}` is replaced by the request's path and
              query).
  silent      accepts connections and never answers.
  certswap    TLS; connection number N is served with the Nth of the --cert/--key pairs (round robin), and every request
              gets `401` + `WWW-Authenticate: Basic` + `Connection: close`.
  hang        answers the first request's headers and then stops sending the body (a stalled transfer).

Prints `READY <port>` once it listens. The log has one line per event:
  CONN <n> cert=<index>            (certswap: a connection and the certificate it was given)
  REQ <n> <METHOD> <path> auth=<none|Basic|Negotiate|...>
"""
import argparse
import os
import socket
import ssl
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ARGS = None
LOCK = threading.Lock()
COUNTER = [0]
INDEX = {}


def log(line):
    with LOCK:
        with open(ARGS.log, "a", encoding="utf-8") as f:
            f.write(line + "\n")


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def _drain(self):
        length = int(self.headers.get("Content-Length") or 0)
        if length:
            self.rfile.read(length)

    def _handle(self):
        self._drain()
        auth = self.headers.get("Authorization", "")
        scheme = auth.split(" ")[0] if auth else "none"
        log(f"REQ {INDEX.get(self.client_address, 0)} {self.command} {self.path} auth={scheme}")
        mode = ARGS.mode
        if mode == "negotiate":
            self.send_response(401)
            self.send_header("WWW-Authenticate", "Negotiate")
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif mode in ("basic", "certswap"):
            self.send_response(401)
            self.send_header("WWW-Authenticate", 'Basic realm="sgd g2"')
            self.send_header("Content-Length", "0")
            self.send_header("Connection", "close")
            self.end_headers()
            self.close_connection = True
        elif mode == "redirect":
            target = ARGS.to.replace("{path}", self.path)
            self.send_response(301)
            self.send_header("Location", target)
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif mode == "hang":
            self.send_response(200)
            self.send_header("Content-Type", "application/x-git-upload-pack-advertisement")
            self.send_header("Content-Length", "1000000")
            self.end_headers()
            self.wfile.flush()
            time.sleep(3600)

    do_GET = do_POST = do_HEAD = _handle


class Server(ThreadingHTTPServer):
    daemon_threads = True

    def get_request(self):
        connection, address = self.socket.accept()
        with LOCK:
            COUNTER[0] += 1
            index = COUNTER[0] - 1
        if ARGS.mode == "certswap":
            pair = index % len(self.contexts)
            log(f"CONN {index} cert={pair}")
            connection = self.contexts[pair].wrap_socket(connection, server_side=True, do_handshake_on_connect=False)
            connection.settimeout(10)
        INDEX[address] = index
        return connection, address

    def process_request_thread(self, request, client_address):
        try:
            if ARGS.mode == "certswap":
                request.do_handshake()
            super().process_request_thread(request, client_address)
        except (ssl.SSLError, OSError):
            try:
                self.shutdown_request(request)
            except Exception:
                pass


def watch_parent():
    def run():
        try:
            while sys.stdin.buffer.read(1024):
                pass
        finally:
            os._exit(0)

    threading.Thread(target=run, daemon=True).start()


def silent(listener):
    held = []
    while True:
        connection, _ = listener.accept()
        with LOCK:
            COUNTER[0] += 1
            log(f"CONN {COUNTER[0] - 1} silent")
        held.append(connection)


def main():
    global ARGS
    p = argparse.ArgumentParser()
    p.add_argument("--mode", required=True)
    p.add_argument("--root")
    p.add_argument("--log", required=True)
    p.add_argument("--to")
    p.add_argument("--cert", action="append", default=[])
    p.add_argument("--key", action="append", default=[])
    ARGS = p.parse_args()
    watch_parent()
    if ARGS.mode == "silent":
        listener = socket.socket()
        listener.bind(("127.0.0.1", 0))
        listener.listen(16)
        print(f"READY {listener.getsockname()[1]}", flush=True)
        silent(listener)
        return
    server = Server(("127.0.0.1", 0), Handler)
    if ARGS.mode == "certswap":
        server.contexts = []
        for cert, key in zip(ARGS.cert, ARGS.key):
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(cert, key)
            server.contexts.append(context)
    print(f"READY {server.server_address[1]}", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
