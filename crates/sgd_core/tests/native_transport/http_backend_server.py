#!/usr/bin/env python3
"""Disposable smart-HTTP(S) Git server for the native_transport prototype tests (harness side, never the product).

Serves bare repositories under --root through `git http-backend` (CGI), on 127.0.0.1 only. It runs in its own process,
so the Git processes it starts are not counted against the code under test.

  python -I http_backend_server.py --git <git> --root <dir> [--user U --password P] [--tls-cert C --tls-key K]
                                   [--log FILE] [--rewrite-hex FROMHEX:TOHEX ...]

Prints `READY <port>` on standard output once it listens. Basic authentication is required for every request when
--user is given (a 401 with `WWW-Authenticate: Basic` otherwise). With --tls-cert it speaks TLS (the tests use a
self-signed certificate). Every request is appended to --log as `METHOD PATH STATUS AUTH` where AUTH is `auth` or
`anon`, so a test can count the round trips and see which ones carried credentials. With --hang-post a POST is
read and never answered. With --close-silently every connection is
closed after its answer (TLS too, without the alert that ends it), and no answer says so.
"""
import argparse
import base64
import os
import re
import time
import ssl
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote, urlsplit

ARGS = None
REWRITES = []
LOG_LOCK = threading.Lock()


def log(line, suffix=""):
    if ARGS.log:
        with LOG_LOCK, open(ARGS.log + suffix, "a", encoding="utf-8") as f:
            f.write((f"[{time.monotonic():.3f}] " if os.environ.get("NETLIB_LOG_TIME") else "") + line + "\n")


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    # as web servers do: an answer's body does not wait until the client has confirmed its head (40 ms)
    disable_nagle_algorithm = True

    def log_message(self, *args):  # silence the default access log
        pass

    def _body(self):
        if self.headers.get("Transfer-Encoding", "").lower() == "chunked":
            data = b""
            while True:
                size = int(self.rfile.readline().strip().split(b";")[0], 16)
                if size == 0:
                    while self.rfile.readline().strip():
                        pass
                    return data
                data += self.rfile.read(size)
                self.rfile.read(2)
        length = int(self.headers.get("Content-Length") or 0)
        data = self.rfile.read(length) if length else b""
        if len(data) != length:
            raise EOFError("short body")
        return data

    def _authorized(self):
        if not ARGS.user:
            return True
        header = self.headers.get("Authorization", "")
        if not header.startswith("Basic "):
            return False
        try:
            user, _, password = base64.b64decode(header[6:]).decode("utf-8").partition(":")
        except Exception:
            return False
        return user == ARGS.user and password == ARGS.password

    def _handle(self):
        if ARGS.close_silently:
            self.close_connection = True
        parts = urlsplit(self.path)
        if ARGS.redirect_from and parts.path.startswith(ARGS.redirect_from):
            target = ARGS.redirect_to + parts.path[len(ARGS.redirect_from):] + ("?" + parts.query if parts.query else "")
            if ARGS.redirect_host:
                origin = ARGS.redirect_host
                if origin.startswith("self"):
                    # "self" = this server's own origin; "self-localhost" = the same port under the name localhost.
                    name = "localhost" if origin == "self-localhost" else "127.0.0.1"
                    origin = f"{'https' if ARGS.tls_cert else 'http'}://{name}:{self.server.server_address[1]}"
                target = origin + target
            self._body()
            self.send_response(301)
            self.send_header("Location", target)
            self.send_header("Content-Length", "0")
            self.end_headers()
            log(f"{self.command} {self.path} 301 -> {target}")
            return
        te = self.headers.get("Transfer-Encoding", "none").lower()
        length = self.headers.get("Content-Length", "none")
        try:
            body = self._body()
        except Exception:
            # The client stopped in the middle of the body (a cancelled push): nothing reaches Git.
            log(f"{self.command} {parts.path} te={te} len={length} body=ABORTED", ".headers")
            self.close_connection = True
            return
        log(f"{self.command} {parts.path} te={te} len={length} body={len(body)} git-protocol={self.headers.get('Git-Protocol', '-')} via={self.headers.get('Via', '-')} proxy-auth={'yes' if self.headers.get('Proxy-Authorization') else 'no'} ua={self.headers.get('User-Agent', '-')}", ".headers")
        if self.command == "POST" and parts.path.endswith("/git-upload-pack"):
            # what the client says it has, one request a line
            log(" ".join(have.decode() for have in re.findall(rb"have ([0-9a-f]{40,64})\n", body)), ".haves")
        if ARGS.hang_post and self.command == "POST":
            time.sleep(3600)
        authed = "auth" if self.headers.get("Authorization") else "anon"
        if not self._authorized():
            self.send_response(401)
            self.send_header("WWW-Authenticate", 'Basic realm="sgd test"')
            self.send_header("Content-Length", "0")
            self.end_headers()
            log(f"{self.command} {self.path} 401 {authed}")
            return
        env = {
            "PATH": os.environ.get("PATH", ""),
            "SYSTEMROOT": os.environ.get("SYSTEMROOT", ""),
            "GIT_PROJECT_ROOT": ARGS.root,
            "GIT_HTTP_EXPORT_ALL": "1",
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_COUNT": "1",
            "GIT_CONFIG_KEY_0": "http.receivepack",
            "GIT_CONFIG_VALUE_0": "true",
            "REQUEST_METHOD": self.command,
            "PATH_INFO": unquote(parts.path),
            "QUERY_STRING": parts.query,
            "CONTENT_TYPE": self.headers.get("Content-Type", ""),
            "CONTENT_LENGTH": str(len(body)),
            "REMOTE_ADDR": "127.0.0.1",
            "REMOTE_USER": ARGS.user or "",
            "SERVER_PROTOCOL": "HTTP/1.1",
        }
        if self.headers.get("Content-Encoding"):
            env["HTTP_CONTENT_ENCODING"] = self.headers["Content-Encoding"]
        if self.headers.get("Git-Protocol"):
            env["HTTP_GIT_PROTOCOL"] = self.headers["Git-Protocol"]
        if not env["REMOTE_USER"]:
            del env["REMOTE_USER"]
        result = subprocess.run([ARGS.git, "http-backend"], input=body, env=env, capture_output=True)
        out = result.stdout
        for sep in (b"\r\n\r\n", b"\n\n"):
            if sep in out:
                head, _, payload = out.partition(sep)
                break
        else:
            head, payload = out, b""
        status = 200
        headers = []
        for line in head.decode("latin-1").splitlines():
            name, _, value = line.partition(":")
            if name.lower() == "status":
                status = int(value.strip().split()[0])
            elif name:
                headers.append((name, value.strip()))
        for before, after in REWRITES:
            # same length, so no length field of the Git protocol changes (R3: text from a server that is not UTF-8)
            payload = payload.replace(before, after)
        self.send_response(status)
        for name, value in headers:
            self.send_header(name, value)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(payload)
        log(f"{self.command} {parts.path} {status} {authed}")

    do_GET = do_POST = do_HEAD = _handle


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
    p.add_argument("--user")
    p.add_argument("--password", default="")
    p.add_argument("--tls-cert")
    p.add_argument("--tls-key")
    p.add_argument("--log")
    p.add_argument("--close-silently", action="store_true")
    p.add_argument("--hang-post", action="store_true")
    p.add_argument("--redirect-from")
    p.add_argument("--redirect-to")
    p.add_argument("--redirect-host", help="absolute origin for the Location header, e.g. http://127.0.0.1:1234")
    p.add_argument("--rewrite-hex", action="append", default=[],
                   help="FROMHEX:TOHEX, the same number of bytes; replaces them in every response body")
    ARGS = p.parse_args()
    for pair in ARGS.rewrite_hex:
        before, _, after = pair.partition(":")
        before, after = bytes.fromhex(before), bytes.fromhex(after)
        assert len(before) == len(after), "--rewrite-hex needs the same length"
        REWRITES.append((before, after))
    watch_parent()
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    if ARGS.tls_cert:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(ARGS.tls_cert, ARGS.tls_key)
        server.socket = context.wrap_socket(server.socket, server_side=True)
    print(f"READY {server.server_address[1]}", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    sys.exit(0)


if __name__ == "__main__":
    main()
