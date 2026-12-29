#!/usr/bin/env python3
"""Tiny single-purpose HTTP(S) servers for the G2 tests of the network engine (harness side, never the product).

They answer the way a bad or odd server does, which Git's `http-backend` never will. Every one listens on 127.0.0.1
only, runs in its own process and ends when the test process that started it ends (it holds our stdin).

  python -I fixture_server.py --mode <mode> --root <dir> --log <file> [options]

Modes
  negotiate   every request gets `401` with `WWW-Authenticate: Negotiate`; an NTLM negotiate message (type 1) gets
              the challenge (type 2) with it. The log shows `msg=<type>` for an NTLM message in the request.
  basic       every request gets `401` with `WWW-Authenticate: Basic`, then the connection is closed.
  redirect    (with --cert/--key: over TLS) every request gets a `301` to --to (an absolute address; `{path}` is replaced by the request's path and
              query), or to the bytes of --to-hex (any text, sent as it is).
  authstatus  a request with no `Authorization` header gets `401` + `WWW-Authenticate: Basic`; one that carries it gets
              the status --status (500, 403, ...), or, with --status 0, the connection is dropped without an answer.
  pushauth    a push to an empty repository: `GET info/refs?service=git-receive-pack` is answered `200` with no sign-in (an
              empty advertisement); a `POST` with no `Authorization` header gets `401` + `WWW-Authenticate: Basic`, one that
              carries it the status --status (default 500) with no body.
  silent      accepts connections and never answers.
  certswap    TLS; a connection is served with the first --cert/--key pair until a request was answered, and
              with the next pair after each answered request (the last one stays); every request
              gets `401` + `WWW-Authenticate: Basic` + `Connection: close`.
  certflip    TLS; like certswap, but the certificate depends only on the connection: the first connection gets the first
              --cert/--key pair, every later one the next (the last stays). A client that sends again on a new connection
              after it accepted the first certificate meets the second one there.
  stall       speaks to one point and then says nothing more, keeping the connection. --at connect: reads and sends
              nothing; --at tls (with --cert/--key): after the TLS handshake; --at request: after the whole request;
              --at middle (with --git): answers as `git http-backend` would until the middle of an answer (of the
              pack of a fetch or clone, of the advertisement with --middle-of advertisement, of
              what a push is answered with --middle-of report; in chunks with --chunked), and reads only the
              start of a push's pack. --place says where that is: `smart_packets.PLACES`; --at again (with --git): answers
              the first question of a fetch or clone, closes the connection without a word when the second comes on it, and
              reads and sends nothing on every later one. Logs `STALL` when it stops, and at which byte of what.
  hang        answers the first request's headers and then stops sending the body (a stalled transfer).

A request that carries the header `X-Sgd-Secret` is logged with ` secret=yes`.
Prints `READY <port>` once it listens. The log has one line per event:
  CONN <n> cert=<index>            (certswap: a connection and the certificate it was given)
  REQ <n> <METHOD> <path> auth=<none|Basic|Negotiate|...>
"""
import argparse
import base64
import gzip
import struct
import os
import socket
import ssl
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import socketserver

# (nothing is written beside the sources)
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import smart_packets

ARGS = None
# (--at again: a connection was closed without an answer)
HAS_CLOSED = threading.Event()
# NTLMSSP type 2: signature, type, target name, flags, challenge, reserved, target info, version, then the payload
def _ntlm_challenge(client_flags=0xE2088297):
    name = "SGD".encode("utf-16-le")
    info = (
        struct.pack("<HH", 2, len(name)) + name  # MsvAvNbDomainName
        + struct.pack("<HH", 1, len(name)) + name  # MsvAvNbComputerName
        + struct.pack("<HH", 0, 0)  # MsvAvEOL
    )
    header = 56
    return (
        b"NTLMSSP\0" + struct.pack("<I", 2)
        + struct.pack("<HHI", len(name), len(name), header)
        + struct.pack("<I", (client_flags | 0x00800000 | 0x00020000 | 0x00000001) & ~0x00000002)
        + b"01234567" + b"\0" * 8
        + struct.pack("<HHI", len(info), len(info), header + len(name))
        + struct.pack("<BBHBBBB", 6, 1, 7600, 0, 0, 0, 15)
        + name + info
    )


LOCK = threading.Lock()
COUNTER = [0]
SERVED = [0]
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
        if "chunked" in (self.headers.get("Transfer-Encoding") or "").lower():
            while True:
                size = int(self.rfile.readline().split(b";")[0].strip() or b"0", 16)
                if size == 0:
                    while self.rfile.readline() not in (b"\r\n", b"\n", b""):
                        pass
                    return
                self.rfile.read(size)
                self.rfile.readline()
        length = int(self.headers.get("Content-Length") or 0)
        if length:
            self.rfile.read(length)

    def _handle(self):
        self._drain()
        auth = self.headers.get("Authorization", "")
        scheme = auth.split(" ")[0] if auth else "none"
        token = auth.split(" ", 1)[1] if " " in auth else ""
        message = ""
        try:
            raw = base64.b64decode(token)
            if raw.startswith(b"NTLMSSP\0"):
                message = f" msg={raw[8]}"
        except Exception:
            pass
        secret = " secret=yes" if self.headers.get("X-Sgd-Secret") else ""
        log(f"REQ {INDEX.get(self.client_address, 0)} {self.command} {self.path}{message} auth={scheme}{secret}")
        with LOCK:
            SERVED[0] += 1
        mode = ARGS.mode
        if mode == "negotiate":
            self.send_response(401)
            # answers an NTLM negotiate message (type 1) with a challenge (type 2), so that a client that goes on
            # sends its response (type 3: the proof of the account's password)
            challenge = "Negotiate"
            if message == " msg=1":
                flags = struct.unpack("<I", base64.b64decode(token)[12:16])[0]
                challenge += " " + base64.b64encode(_ntlm_challenge(flags)).decode()
            self.send_header("WWW-Authenticate", challenge)
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif mode in ("basic", "certswap", "certflip"):
            self.send_response(401)
            self.send_header("WWW-Authenticate", 'Basic realm="sgd g2"')
            self.send_header("Content-Length", "0")
            self.send_header("Connection", "close")
            self.end_headers()
            self.close_connection = True
        elif mode == "authstatus":
            if not auth:
                self.send_response(401)
                self.send_header("WWW-Authenticate", 'Basic realm="sgd g2"')
            elif ARGS.status == 0:
                self.close_connection = True
                try:
                    self.connection.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
                return
            else:
                self.send_response(ARGS.status)
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif mode == "pushauth":
            if self.command == "GET":
                head = b"# service=git-receive-pack\n"
                first = b"0" * 40 + b" capabilities^{}\0report-status delete-refs ofs-delta\n"
                body = b"%04x" % (len(head) + 4) + head + b"0000" + b"%04x" % (len(first) + 4) + first + b"0000"
                self.send_response(200)
                self.send_header("Content-Type", "application/x-git-receive-pack-advertisement")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return
            if not auth:
                self.send_response(401)
                self.send_header("WWW-Authenticate", 'Basic realm="sgd g2"')
            else:
                self.send_response(ARGS.status)
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif mode == "redirect":
            if ARGS.to_hex is not None:
                target = bytes.fromhex(ARGS.to_hex).decode("latin-1")
            else:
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
    def server_bind(self):
        # (HTTPServer asks for this computer's name, which can take half a minute on macOS)
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]

    daemon_threads = True

    def get_request(self):
        connection, address = self.socket.accept()
        with LOCK:
            COUNTER[0] += 1
            index = COUNTER[0] - 1
        if ARGS.mode in ("certswap", "certflip"):
            with LOCK:
                pair = min(SERVED[0] if ARGS.mode == "certswap" else index, len(self.contexts) - 1)
            log(f"CONN {index} cert={pair}")
            connection = self.contexts[pair].wrap_socket(connection, server_side=True, do_handshake_on_connect=False)
            connection.settimeout(10)
        INDEX[address] = index
        return connection, address

    def process_request_thread(self, request, client_address):
        try:
            if ARGS.mode in ("certswap", "certflip"):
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


def stall_here(what):
    log(f"STALL {what}")
    time.sleep(3600)


def read_request(stream):
    """The method, the path and the headers of the next request; None when the connection ended."""
    line = stream.readline().decode("latin-1").split()
    if len(line) < 2:
        return None
    headers = {}
    while True:
        header = stream.readline().decode("latin-1").strip()
        if not header:
            return line[0], line[1], headers
        name, _, value = header.partition(":")
        headers[name.lower()] = value.strip()


def read_body(stream, headers):
    if headers.get("transfer-encoding", "").lower() != "chunked":
        return stream.read(int(headers.get("content-length", "0")))
    body = b""
    while True:
        size = int(stream.readline().split(b";")[0], 16)
        body += stream.read(size)
        stream.readline()
        if size == 0:
            return body


def serve_git(connection, stream):
    """Smart HTTP over the repositories below --root, up to the middle."""
    while True:
        request = read_request(stream)
        if request is None:
            return
        method, path, headers = request
        path, _, query = path.partition("?")
        service = query.split("service=git-")[-1] if method == "GET" else path.rsplit("/git-", 1)[-1]
        repository = os.path.join(ARGS.root, path.lstrip("/").split("/")[0])
        command = [ARGS.git, service, "--stateless-rpc"]
        if method == "GET":
            head = f"# service=git-{service}\n".encode()
            log(f"{method} {path} {service}: Git starts")
            # (not this server's own input: `watch_parent` reads it, and on Windows a program that gets it then hangs at its start)
            body = subprocess.run(command + ["--advertise-refs", repository], stdin=subprocess.DEVNULL, capture_output=True, check=True).stdout
            log(f"Git has ended: {len(body)} bytes")
            body = b"%04x" % (len(head) + 4) + head + b"0000" + body
            kind = f"application/x-git-{service}-advertisement"
        elif service == "receive-pack" and headers.get("content-length") == "4":
            # the small request before a large push, which only asks whether it may
            stream.read(4)
            connection.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-git-receive-pack-result\r\n"
                               b"Content-Length: 0\r\n\r\n")
            continue
        elif service == "receive-pack" and ARGS.middle_of != "report":
            log("the first bytes of the push are awaited")
            stream.read(1024)
            stall_here("in the pack that is sent")
        else:
            sent = read_body(stream, headers)
            if ARGS.at == "again":
                HAS_CLOSED.set()
                log("closed without an answer")
                connection.shutdown(socket.SHUT_RDWR)
                return
            if headers.get("content-encoding") == "gzip":
                sent = gzip.decompress(sent)
            log(f"{method} {service}, {len(sent)} bytes: Git starts")
            body = subprocess.run(command + [repository], input=sent, capture_output=True, check=True).stdout
            log(f"Git has ended: {len(body)} bytes")
            kind = f"application/x-git-{service}-result"
        to_the_middle = ARGS.middle_of == "advertisement" or method == "POST"
        # (in the advertisement it is the same everywhere: the limit counts)
        stop = 0 if not to_the_middle else len(body) // 2 if method == "GET" else smart_packets.byte_to_stop_at(body, ARGS.place)
        half = body[:stop]
        length = f"Content-Length: {len(body)}"
        if to_the_middle and ARGS.chunked:
            # (silent after a whole chunk, before the size of the next)
            length, half = "Transfer-Encoding: chunked", b"%x\r\n%s\r\n" % (len(half), half) if half else b""
        connection.sendall(f"HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n{length}\r\n\r\n".encode())
        if to_the_middle:
            connection.sendall(half)
            stall_here(f"in the answer to {method} {service}, {smart_packets.describe(body, stop)}")
        connection.sendall(body)


def stall_one(connection, context):
    try:
        if ARGS.at == "connect":
            stall_here("after connect")
        if HAS_CLOSED.is_set():
            stall_here("on the connection after the one that was closed")
        if context:
            connection = context.wrap_socket(connection, server_side=True)
        if ARGS.at == "tls":
            stall_here("after the TLS handshake")
        stream = connection.makefile("rb")
        if ARGS.at == "request":
            request = read_request(stream)
            if request and request[0] == "POST":
                read_body(stream, request[2])
            stall_here("after the request")
        serve_git(connection, stream)
    except Exception as error:
        log(f"END {error!r}")


def stall(listener):
    context = None
    if ARGS.cert:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(ARGS.cert[0], ARGS.key[0])
    while True:
        connection, _ = listener.accept()
        log("a connection")
        threading.Thread(target=stall_one, args=(connection, context), daemon=True).start()


def main():
    global ARGS
    p = argparse.ArgumentParser()
    p.add_argument("--mode", required=True)
    p.add_argument("--root")
    p.add_argument("--log", required=True)
    p.add_argument("--to")
    p.add_argument("--to-hex", dest="to_hex")
    p.add_argument("--status", type=int, default=500)
    p.add_argument("--cert", action="append", default=[])
    p.add_argument("--key", action="append", default=[])
    p.add_argument("--at", choices=["connect", "tls", "request", "middle", "again"])
    p.add_argument("--git")
    p.add_argument("--middle-of", dest="middle_of", choices=["pack", "advertisement", "report"], default="pack")
    p.add_argument("--place", choices=smart_packets.PLACES, default="inside", help="with middle: where in the pack, or in the report")
    p.add_argument("--chunked", action="store_true", help="with middle: the answer comes in chunks")
    ARGS = p.parse_args()
    watch_parent()
    if ARGS.mode == "silent":
        listener = socket.socket()
        listener.bind(("127.0.0.1", 0))
        listener.listen(16)
        print(f"READY {listener.getsockname()[1]}", flush=True)
        silent(listener)
        return
    if ARGS.mode == "stall":
        listener = socket.socket()
        listener.bind(("127.0.0.1", 0))
        listener.listen(16)
        print(f"READY {listener.getsockname()[1]}", flush=True)
        stall(listener)
        return
    server = Server(("127.0.0.1", 0), Handler)
    if ARGS.mode in ("certswap", "certflip"):
        server.contexts = []
        for cert, key in zip(ARGS.cert, ARGS.key):
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(cert, key)
            server.contexts.append(context)
    if ARGS.mode == "redirect" and ARGS.cert:
        # HTTPS: the handshake happens on the first read, in the handler's thread, so a failing client never blocks accept
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(ARGS.cert[0], ARGS.key[0])
        server.socket = context.wrap_socket(server.socket, server_side=True, do_handshake_on_connect=False)
    print(f"READY {server.server_address[1]}", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
