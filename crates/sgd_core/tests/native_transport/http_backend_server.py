#!/usr/bin/env python3
"""Disposable smart-HTTP(S) Git server for the native_transport prototype tests (harness side, never the product).

Serves bare repositories under --root through `git http-backend` (CGI), on 127.0.0.1 only. It runs in its own process,
so the Git processes it starts are not counted against the code under test.

  python -I http_backend_server.py --git <git> --root <dir> [--user U --password P] [--plain-status CODE]
                                   [--second-user U --second-password P --only-user U --otherwise CODE] [--lfs]
                                   [--tls-cert C --tls-key K]
                                   [--log FILE] [--rewrite-hex FROMHEX:TOHEX ...]

Prints `READY <port>` on standard output once it listens. Basic authentication is required for every request when
--user is given (a 401 with `WWW-Authenticate: Basic` otherwise). With --tls-cert it speaks TLS (the tests use a
self-signed certificate). Every request is appended to --log as `METHOD PATH STATUS AUTH` where AUTH is `auth` or
`anon`, so a test can count the round trips and see which ones carried credentials; `.connections`
has a line for each connection. With --hang-post a POST is
read and never answered. With --close-silently every connection is
closed after its answer (TLS too, without the alert that ends it), and no answer says so. `.served` has a line
`PORT METHOD` for each request, PORT being the client's: which requests came on one connection.

What a server may do with the connection a list of references went out on (native_push_connection.rs): --idle-ms closes it
when no request follows for so long (0: at once), --say-close and --http-1-0 say in the answer that it is not to be used
again or what an older server says, --stray writes bytes nobody asked for. --drop-push gives a push to Git and closes the
connection without an answer; --open-list asks for the sign-in only when objects are sent or asked for.
--hang-up-on METHOD closes a connection when a request of that kind comes on it, read and without an answer, if it had an answer
before; that once, or with --hang-up-always each time and on a new connection too; with --hang-up-unread the body isn't read, and
--hang-up-saying nonsense|half sends a line that is no answer first, or the beginning of an answer. With --hang-up-signed only a
request with a sign-in counts; with --hang-up-then-silent the next one after that gets no answer.
--take-of-push NAME: the file NAME in the root says how many bytes of a push are read (`1000`, or `1000 reset`). Git gets those,
and the connection is closed without an answer, or reset. `.taken` has a line `reads` when a push begins, and then one with how
many bytes came. (A push that ends before that is given to Git as far as it came, as a server does that passes on what it reads.)
`.got` has a line for each before Git gets it: how many bytes came, and how long the last three chunks were.
--endless-question: the 401 to a POST says that it has a body, and that never ends. `.own` has a line for each request with the
headers that begin with X-.
--reset WHEN ends every connection with a reset: once it is there, after a request, or after a 403 to it.

How a push may be refused (native_push_connection/sign_in.rs): --push-status STATUS after it was read; --refuse-unread STATUS
before its body is read, and the connection is closed (401: only without a sign-in); --refuse-in-pack STATUS the same after
100 KB of a push in chunks. --refuse-at BYTES is how much of the body is read before either of them (below zero: all),
--refuse-late SECONDS how long they wait then, --refuse-cut BYTES how much of the answer comes; --small-window keeps the client
from sending more than is read. --refuse-hard: the connection is reset with the answer, which Windows drops then if nobody has read
it; --refuse-lost: it is reset instead of an answer. Neither holds for the small request. --asks-after-push: Git gets
the first push, its connection is reset instead of an answer, and from then on a sign-in is wanted. --refuse-fetch STATUS is the same for the question for objects. --stray-status STATUS sends a second
answer a moment after the list. --slow-push SECONDS waits before the answer. --answer-first sends "go on" and the head of a
success before it reads a push in chunks, --answer-late SECONDS waits before that. --pack-status STATUS is the answer to a push, but not to the small request before it; --push-type TYPE says
what Git's answer to one is. `.pushes` has a line `PORT SIZE AUTH STATUS SHA1` for each request with a push, SIZE
being its length or `chunked`, SHA1 that of its body.

How an answer begins and ends (native_push_connection/answers.rs): --interim "103 Early Hints|Link: x" says that before every
answer, --interim-times often, with --interim-every SECONDS after each. --end HOW ends the lists and the answers with objects or a report: `close` gives no length, and the
end of the connection is theirs; `cut-length`, `cut-chunk` and `cut-close` leave out the last --cut bytes of one with a length, in
chunks, and without either. --end-of list|rest: only these.
For native_push_connection/at_its_end.rs: --behind FILE, --behind-to list|post|401|301. --trailers sends answers in chunks, with two
fields after the last one. --list-status STATUS answers the list without a body, and --question-text BYTES gives a 401 one.
--list-type TYPE and --objects-type TYPE say what the list, and the answer with objects, is.
--distance MS: the server is so far away, there and back.
--one HOW: the server takes one connection at a time. Another one is `closed` at once, stays `mute` (it gets no answer, nor TLS), or waits
in the `queue` until the one before it has ended. `.came` and `.ended` have a line for each connection that came, and ended.
--two-steps: a sign-in with NTLM, which needs the same connection for its two steps, and counts for that connection. (Any
password is taken: the client's part is what is tested.)
--by-operation: the header X-Operation says how its transfer is asked for a sign-in, by its beginning: `basic`, `ntlm` (as above),
`digest`, or anything else for not at all. With `digest` the connection ends with each question, and a question is for one method;
with `kept` in the name the connection stays, and with `all` a question is for every request. With `each` the connection ends with
each answer that is no question, so that NTLM begins again with the next request. With `beside` a question has another kind before its
own, in the same line: one that nobody knows before `basic`, and Basic, which is not taken, before the others. `.story` has a line for each answer: PORT OPERATION
METHOD SIZE SIGN-IN STATUS, SIGN-IN being the kind and nothing of its content.
--hold-at WHAT:N, WHAT being `question` (a 401), `GET` or `POST`: the Nth of a transfer whose X-Operation has `held` in it waits until
there is a file `go` in the root. `.held` has a line when it waits. --then HOW is what comes then: `end`, the connection is closed
without an answer, or `not-yet 103 Early Hints`, the request is read, that is said, and nothing more; with `taken 103 Early Hints`
Git gets the request, too, as with --drop-push.
"""
import argparse
import base64
import hashlib
import io
import json
import os
import re
import select
import socket
import struct
import time
import ssl
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import socketserver
from urllib.parse import unquote, urlsplit
from urllib.request import parse_http_list, parse_keqv_list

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

    def setup(self):
        if ARGS.one and ARGS.tls_cert and not ARGS.distance:
            self.request.do_handshake()
        if ARGS.distance:
            # the way there and back, for the connection and for TLS: each connection by itself, so that several can begin at once
            time.sleep(ARGS.distance / 1000)
            if ARGS.tls_cert:
                select.select([self.request], [], [])
                time.sleep(ARGS.distance / 1000)
                self.request.do_handshake()
        super().setup()
        if ARGS.reset:
            # the end of the connection is a reset, and not the end TLS has
            self.connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
        log(f"from port {self.client_address[1]}", ".connections")

    def _take(self, size):
        """So many bytes of the body, less at its end. (Without a buffer a read can give less than that.)"""
        data = b""
        while len(data) < size:
            part = self.rfile.read(size - len(data))
            if not part:
                break
            data += part
        return data

    def _body(self):
        if self.headers.get("Transfer-Encoding", "").lower() == "chunked":
            # (joined once at the end: a pack comes in very many small chunks, and adding each one to the bytes before it
            # copies them all every time, which took most of the time of a large push)
            pieces = []
            while True:
                size = int(self.rfile.readline().strip().split(b";")[0], 16)
                if size == 0:
                    while self.rfile.readline().strip():
                        pass
                    self.chunks = len(pieces)
                    return b"".join(pieces)
                pieces.append(self._take(size))
                self._take(2)
        length = int(self.headers.get("Content-Length") or 0)
        data = self._take(length)
        if len(data) != length:
            raise EOFError("short body")
        return data

    def _beginning(self, size):
        """So many bytes of the body, or as many as came, and how long its last chunks were."""
        data = bytearray()
        chunks = []

        def take(end):
            while len(data) < end and (part := self.rfile.read1(end - len(data))):
                data.extend(part)
            return len(data) == end

        try:
            if self.headers.get("Transfer-Encoding", "").lower() != "chunked":
                take(min(size, int(self.headers.get("Content-Length") or 0)))
            else:
                while len(data) < size and (chunk := int(self.rfile.readline().strip() or b"0", 16)):
                    chunks.append(chunk)
                    if not take(min(len(data) + chunk, size)):
                        break
                    if len(data) < size:
                        self._take(2)
        except OSError:
            pass  # (a reset)
        return bytes(data), chunks[-3:]

    def _take_of_push(self):
        with open(os.path.join(ARGS.root, ARGS.take_of_push), encoding="ascii") as f:
            size, *how = f.read().split()
        log("reads", ".taken")
        body, chunks = self._beginning(int(size))
        log(" ".join(map(str, [len(body), *chunks])), ".got")
        subprocess.run([ARGS.git, "http-backend"], input=body, env=self._environment(len(body)), capture_output=True)
        log(str(len(body)), ".taken")
        if how:
            self.connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
            self.close_connection = True
        else:
            self._hang_up()

    # (of this connection: --two-steps)
    signed_in = False

    def _two_steps(self):
        """Which message of NTLM the request has (1 or 3), or 0; and the first one."""
        scheme, _, message = self.headers.get("Authorization", "").partition(" ")
        message = base64.b64decode(message) if scheme == "NTLM" else b""
        return (message[8], message) if message.startswith(b"NTLMSSP\0") else (0, message)

    def _digest(self):
        """Whether the sign-in with Digest (RFC 7616, MD5) is right, and whether it answers a question for this method."""
        scheme, _, text = self.headers.get("Authorization", "").partition(" ")
        said = parse_keqv_list(parse_http_list(text)) if scheme == "Digest" else {}
        if said.get("username") != ARGS.user:
            return False, False

        def md5(*parts):
            return hashlib.md5(":".join(parts).encode(), usedforsecurity=False).hexdigest()

        middle = [said[name] for name in (("nonce", "nc", "cnonce", "qop") if "qop" in said else ("nonce",))]
        wanted = md5(md5(ARGS.user, said["realm"], ARGS.password), *middle, md5(self.command, said["uri"]))
        return said["response"] == wanted, self._named("all") or said["nonce"].startswith(self.command)

    def _kind(self):
        """How this request is asked for a sign-in, if at all."""
        if ARGS.by_operation:
            return self.headers.get("X-Operation", "").partition("-")[0]
        return "ntlm" if ARGS.two_steps else "basic" if ARGS.user else ""

    def _named(self, word):
        """Whether the operation has this word in its name."""
        return word in self.headers.get("X-Operation", "").split("-")

    # (--hold-at: how many came)
    came = 0

    # (of this request: what comes of it, --then)
    then = ""

    def _hold(self, what):
        """Waits where this one is to wait. What is to come of it then."""
        wanted, _, nth = (ARGS.hold_at or "").partition(":")
        operation = self.headers.get("X-Operation", "")
        if what != wanted or "held" not in operation:
            return ""
        with LOG_LOCK:
            Handler.came += 1
            number = Handler.came
        if number != int(nth):
            return ""
        log(operation, ".held")
        until = time.monotonic() + 40
        while not os.path.exists(os.path.join(ARGS.root, "go")) and time.monotonic() < until:
            time.sleep(0.005)
        return ARGS.then or ""

    def _not_yet(self):
        """All that comes is that there is no answer yet."""
        self.wfile.write(f"HTTP/1.1 {self.then.partition(' ')[2]}\r\n\r\n".encode())
        self._hang_up()

    account = None

    def _authorized(self):
        kind = self._kind()
        if kind == "ntlm":
            self.signed_in = self.signed_in or self._two_steps()[0] == 3
            return self.signed_in
        if kind == "digest":
            return all(self._digest())
        if kind != "basic" or (ARGS.asks_after_push and not Handler.has_taken):
            return True
        header = self.headers.get("Authorization", "")
        if not header.startswith("Basic "):
            return False
        try:
            user, _, password = base64.b64decode(header[6:]).decode("utf-8").partition(":")
        except Exception:
            return False
        accounts = [(ARGS.user, ARGS.password)]
        if ARGS.second_user:
            accounts.append((ARGS.second_user, ARGS.second_password))
        if (user, password) not in accounts:
            return False
        self.account = user
        return True

    def _question(self):
        if self._named("beside"):
            other = 'Unknown realm="a, b", odd = "c"' if self._kind() == "basic" else 'Basic realm="sgd test"'
            return f"{other}, {self._question_of_kind()}"
        return self._question_of_kind()

    def _question_of_kind(self):
        if self._kind() == "digest":
            stale = ", stale=true" if self._digest()[0] else ""
            return f'Digest realm="sgd test", qop="auth", algorithm=MD5, nonce="{self.command}{time.monotonic_ns()}"{stale}'
        if self._kind() != "ntlm":
            return 'Basic realm="sgd test"'
        step, message = self._two_steps()
        if step != 1:
            return "NTLM"
        # [MS-NLMP] 2.2.1.2: the flags are the client's, with a target and what is said of it, and without OEM names
        name = "SGD".encode("utf-16-le")
        info = b"".join(struct.pack("<HH", kind, len(name)) + name for kind in (2, 1)) + bytes(4)
        flags = (struct.unpack_from("<I", message, 12)[0] | 0x00820001) & ~0x00000002
        answer = b"NTLMSSP\0" + struct.pack("<IHHII", 2, len(name), len(name), 56, flags) + b"01234567" + bytes(8)
        answer += struct.pack("<HHIBBHBBBB", len(info), len(info), 56 + len(name), 6, 1, 7600, 0, 0, 0, 15) + name + info
        return "NTLM " + base64.b64encode(answer).decode()

    # (how many pushes came: for what happens to the first ones only; and --asks-after-push)
    pushes = 0
    has_taken = False
    # (of this connection, and how many connections were closed on a request)
    requests = 0
    hung_up = 0

    def _hang_up(self):
        self.close_connection = True
        try:
            self.connection.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass

    def handle(self):
        if ARGS.reset != "connection":
            super().handle()
            time.sleep(ARGS.close_late / 1000)

    def _push(self, status, body=None):
        """Writes a request with a push down."""
        chunked = self.headers.get("Transfer-Encoding", "").lower() == "chunked"
        size = "chunked" if chunked else self.headers.get("Content-Length", "none")
        digest = "unread" if body is None else hashlib.sha1(body).hexdigest()
        log(f"{self.client_address[1]} {size} {self._signed()} {status} {digest}", ".pushes")

    def _signed(self):
        return "auth" if self.headers.get("Authorization") else "anon"

    def send_response(self, status, message=None):
        if ARGS.by_operation:
            kind = (self.headers.get("Authorization") or "-").split(" ")[0]
            kind += str(self._two_steps()[0]) if kind == "NTLM" else ""
            size = self.headers.get("Content-Length") or self.headers.get("Transfer-Encoding") or "0"
            log(f"{self.client_address[1]} {self.headers.get('X-Operation', '-')} {self.command} {size} {kind} {status}", ".story")
        if ARGS.interim:
            lines = ["HTTP/1.1 " + ARGS.interim[0], *ARGS.interim[1:], "", ""]
            for _ in range(ARGS.interim_times if ARGS.interim_every else 1):
                self.wfile.write("\r\n".join(lines).encode() * (1 if ARGS.interim_every else ARGS.interim_times))
                time.sleep(ARGS.interim_every)
        super().send_response(status, message)

    def _end(self, payload):
        """The rest of an answer, and how it ends."""
        self.close_connection = True
        self.send_header("Connection", "close")
        part = payload[:-ARGS.cut]
        if ARGS.end == "cut-length":
            self.send_header("Content-Length", str(len(payload)))
        elif ARGS.end == "cut-chunk":
            self.send_header("Transfer-Encoding", "chunked")
            part = b"%x\r\n%s\r\n" % (len(part), part)
        self.end_headers()
        self.wfile.write(payload if ARGS.end == "close" else part)
        if ARGS.end == "close" and ARGS.tls_cert:
            try:
                self.connection.unwrap()  # (it says so over TLS, and a cut connection does not)
            except OSError:
                pass

    def _reset(self):
        """The connection ends at once when this request is done with."""
        self.connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
        self.close_connection = True

    def _refuse(self, status, at=0):
        """Answers, and closes the connection, when `at` bytes of the body are read."""
        at = at if ARGS.refuse_at is None else ARGS.refuse_at
        if at < 0:
            self._body()
        else:
            self._take(min(at, int(self.headers.get("Content-Length") or at)))
        time.sleep(ARGS.refuse_late)
        if self.path.endswith("/git-receive-pack"):
            self._push(status)
        if (ARGS.refuse_hard or ARGS.refuse_lost) and self.headers.get("Content-Length") != "4":
            self._reset()
            if ARGS.refuse_lost:
                return
        if ARGS.refuse_cut:
            head = f"HTTP/1.1 {status} {self.responses[status][0]}\r\nContent-Length: 0\r\n"
            self.wfile.write(head.encode()[:ARGS.refuse_cut])
            self.close_connection = True
            return
        self.send_response(status)
        if status == 401:
            self.send_header("WWW-Authenticate", 'Basic realm="sgd test"')
        self.send_header("Content-Length", "0")
        self.send_header("Connection", "close")
        self.end_headers()
        self.close_connection = True

    def _handle(self):
        self.begun, self.chunks = time.monotonic(), 0
        self.connection.settimeout(None)
        log(f"{self.client_address[1]} {self.command}", ".served")
        time.sleep(ARGS.distance / 1000)
        if ARGS.close_silently or ARGS.reset:
            self.close_connection = True
        if ARGS.reset == "request":
            return
        self.requests += 1
        own = [f"{name}: {value}" for name, value in self.headers.items() if name.lower().startswith("x-")]
        if own:
            log(", ".join(own), ".own")
            log(f"{self.client_address[1]} {', '.join(own)}", ".whose")
        self.then = self._hold(self.command)
        if self.then == "end":
            return self._hang_up()
        counts = ARGS.hang_up_on == self.command and (self.headers.get("Authorization") or not ARGS.hang_up_signed)
        if counts and ARGS.hang_up_then_silent and Handler.hung_up:
            time.sleep(3600)
        if counts and (ARGS.hang_up_always or (self.requests > 1 and not Handler.hung_up)):
            Handler.hung_up += 1
            if not ARGS.hang_up_unread:
                self._body()
            if ARGS.hang_up_saying:
                self.wfile.write({"nonsense": b"this is no answer\r\n\r\n",
                                  "half": b"HTTP/1.1 200 OK\r\nContent-Ty"}[ARGS.hang_up_saying])
            return self._hang_up()
        if ARGS.reset == "answer":
            self.send_response(403)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        parts = urlsplit(self.path)
        push = self.command == "POST" and parts.path.endswith("/git-receive-pack")
        chunked = self.headers.get("Transfer-Encoding", "").lower() == "chunked"
        if push and ARGS.take_of_push and self.headers.get("Content-Length") != "4":
            return self._take_of_push()
        if push and ARGS.refuse_unread and not (ARGS.refuse_unread == 401 and self._authorized()):
            return self._refuse(ARGS.refuse_unread)
        if push and ARGS.refuse_in_pack and chunked:
            return self._refuse(ARGS.refuse_in_pack, 100_000)
        if ARGS.refuse_fetch and self.command == "POST" and parts.path.endswith("/git-upload-pack"):
            return self._refuse(ARGS.refuse_fetch)
        if push and ARGS.answer_first and chunked:
            time.sleep(ARGS.answer_late)
            self.wfile.write(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nConnection: close\r\n"
                             b"Content-Type: application/x-git-receive-pack-result\r\n"
                             b"Transfer-Encoding: chunked\r\n\r\n")
        if ARGS.list_status and self.command == "GET":
            self.send_response(ARGS.list_status)
            return self.end_headers()
        if ARGS.redirect_from and parts.path.startswith(ARGS.redirect_from):
            target = ARGS.redirect_to + parts.path[len(ARGS.redirect_from):] + ("?" + parts.query if parts.query else "")
            if ARGS.redirect_host:
                origin = ARGS.redirect_host
                if origin.startswith("self"):
                    # "self" = this server's own origin; "self-localhost" = the same port under the name localhost.
                    name = "localhost" if origin == "self-localhost" else "127.0.0.1"
                    origin = f"{'https' if ARGS.tls_cert else 'http'}://{name}:{self.server.server_address[1]}"
                target = origin + target
            body = self._body()
            if push:
                self._push(301, body)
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
        if self.then.startswith("not-yet"):
            return self._not_yet()
        if push and len(body) > 4:
            with LOG_LOCK:
                Handler.pushes += 1
                number = Handler.pushes
            if number <= ARGS.lose_push:
                self._push(599, body)  # (nobody gets it)
                return self._hang_up()
            if number == 1 and ARGS.late_push:
                self._hang_up()
                time.sleep(ARGS.late_push)
            if number > 1:
                time.sleep(ARGS.next_push_waits)
        if self.command == "GET" and Handler.pushes:
            time.sleep(ARGS.next_list_waits)
        if push and ARGS.slow_push:
            time.sleep(ARGS.slow_push)
        if ARGS.hang_post and self.command == "POST":
            time.sleep(3600)
        authed = "auth" if self.headers.get("Authorization") else "anon"
        if self.headers.get("Authorization") and self._authorized() and ARGS.user:
            log(f"{self.command} {parts.path} {self.account}", ".users")
        if ARGS.only_user and self._authorized() and self.account != ARGS.only_user:
            log(f"{self.command} {self.path} {ARGS.otherwise} {authed}")
            self.send_response(ARGS.otherwise)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if ARGS.plain_status and self._authorized():
            log(f"{self.command} {self.path} {ARGS.plain_status} {authed}")
            self.send_response(ARGS.plain_status)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if not self._authorized() and not (ARGS.open_list and self.command == "GET"):
            log(f"{self.command} {self.path} 401 {authed}")
            if push:
                self._push(401, body)
            self._hold("question")
            self.send_response(401)
            self.send_header("WWW-Authenticate", self._question())
            if self._kind() == "digest" and not self._named("kept"):
                self.send_header("Connection", "close")
            if ARGS.endless_question and self.command == "POST":
                self.send_header("Content-Length", "100")
                self.end_headers()
                self.wfile.write(b"sign in")
                time.sleep(3600)
            self.send_header("Content-Length", str(ARGS.question_text))
            self.end_headers()
            self.wfile.write(b"?" * ARGS.question_text)
            return
        if ARGS.lfs and ("/info/lfs/" in parts.path or parts.path.startswith("/lfs-object/")):
            return self._large_file(parts.path, body)
        refused = ARGS.push_status or (push and len(body) > 4 and ARGS.pack_status)
        if refused and parts.path.endswith("/git-receive-pack"):
            if push:
                self._push(refused, body)
            self.send_response(refused)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        env = self._environment(len(body))
        asked = time.monotonic()
        result = subprocess.run([ARGS.git, "http-backend"], input=body, env=env, capture_output=True)
        if self.command == "POST":
            log(f"{parts.path} body={len(body)} chunks={self.chunks} received in {asked - self.begun:.3f} s, "
                f"answered by Git in {time.monotonic() - asked:.3f} s", ".uploads")
        if self.then.startswith("taken"):
            return self._not_yet()
        if ARGS.asks_after_push and push and len(body) > 4 and not Handler.has_taken:
            Handler.has_taken = True
            self._push(0, body)
            return self._reset()
        if ARGS.drop_push and parts.path.endswith("/git-receive-pack"):
            if push:
                self._push(0, body)
            self.close_connection = True
            return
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
        if push and ARGS.one_byte:
            self._push(0, body)
            self.wfile.write(b"H")
            return self._hang_up()
        # (before the answer: a client that has it may read the log at once)
        log(f"{self.command} {parts.path} {status} {authed}")
        if push:
            self._push(status, body)
            if ARGS.answer_first and chunked:
                self.wfile.write(b"%x\r\n%s\r\n0\r\n\r\n" % (len(payload), payload))
                self.close_connection = True
                return
        self.send_response(status)
        for name, value in headers:
            if push and len(body) > 4 and ARGS.push_type and name.lower() == "content-type":
                value = ARGS.push_type
            if name.lower() == "content-type" and not push:
                value = (ARGS.list_type if self.command == "GET" else ARGS.objects_type) or value
            self.send_header(name, value)
        if ARGS.end and (ARGS.end_of != "rest" if self.command == "GET" else ARGS.end_of != "list" and len(body) > 4):
            return self._end(payload)
        self.send_header("Content-Length", str(len(payload)))
        if ARGS.say_close or (ARGS.by_operation and self._named("each")):
            self.send_header("Connection", "close")
        if ARGS.http_1_0:
            self.send_header("Connection", "keep-alive")
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(payload)
        if ARGS.http_1_0:
            self.close_connection = False
        if ARGS.stray and self.command == "GET":
            time.sleep(0.05)
            self.wfile.write(b"stray")
        if ARGS.stray_status and self.command == "GET":
            time.sleep(0.05)
            self.wfile.write(f"HTTP/1.1 {ARGS.stray_status} Stray\r\nContent-Length: 0\r\n\r\n".encode())
        if ARGS.idle_ms is not None and self.command == "GET":
            if ARGS.idle_ms == 0:
                self.close_connection = True
            else:
                self.connection.settimeout(ARGS.idle_ms / 1000)

    def _environment(self, length):
        """What `git http-backend` is told of the request, whose body has `length` bytes."""
        parts = urlsplit(self.path)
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
            "CONTENT_LENGTH": str(length),
            "REMOTE_ADDR": "127.0.0.1",
            "REMOTE_USER": ARGS.user or "",
            "SERVER_PROTOCOL": "HTTP/1.1",
        }
        if self.headers.get("Content-Encoding"):
            env["HTTP_CONTENT_ENCODING"] = self.headers["Content-Encoding"]
        if self.headers.get("Git-Protocol"):
            env["HTTP_GIT_PROTOCOL"] = self.headers["Git-Protocol"]
        # (the harness's own global settings, as the other servers have them)
        if os.environ.get("GIT_CONFIG_GLOBAL"):
            env["GIT_CONFIG_GLOBAL"] = os.environ["GIT_CONFIG_GLOBAL"]
        if not env["REMOTE_USER"]:
            del env["REMOTE_USER"]
        return env

    def _large_file(self, path, body):
        """A Git LFS server with its objects in <root>/lfs: the batch request and the objects themselves."""
        folder = os.path.join(ARGS.root, "lfs")
        os.makedirs(folder, exist_ok=True)
        status, kind, answer = 200, "application/vnd.git-lfs+json", b""
        if path.startswith("/lfs-object/"):
            oid = os.path.basename(path)
            kind = "application/octet-stream"
            if self.command == "PUT":
                with open(os.path.join(folder, oid), "wb") as f:
                    f.write(body)
            else:
                with open(os.path.join(folder, oid), "rb") as f:
                    answer = f.read()
        elif path.endswith("/objects/batch"):
            asked = json.loads(body)
            objects = []
            for one in asked["objects"]:
                entry = {"oid": one["oid"], "size": one["size"]}
                there = os.path.exists(os.path.join(folder, one["oid"]))
                href = {"href": f"http://127.0.0.1:{self.server.server_address[1]}/lfs-object/{one['oid']}"}
                if asked["operation"] == "download":
                    entry["actions"] = {"download": href}
                elif not there:
                    # as most servers do: the answer says what to send the object with
                    href["header"] = {"Authorization": self.headers.get("Authorization", "")}
                    entry["authenticated"] = True
                    entry["actions"] = {"upload": href}
                objects.append(entry)
            answer = json.dumps({"transfer": "basic", "objects": objects}).encode()
        else:
            status = 404
        log(f"{self.command} {path} {status} {'auth' if self.headers.get('Authorization') else 'anon'}")
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(answer)))
        self.end_headers()
        self.wfile.write(answer)

    def _in_one_piece(self):
        if not ARGS.behind and not ARGS.trailers:
            return self._handle()
        real, self.wfile = self.wfile, io.BytesIO()
        try:
            self._handle()
        finally:
            answer, self.wfile = self.wfile.getvalue(), real
        if answer and ARGS.trailers:
            head, _, body = answer.partition(b"\r\n\r\n")
            head = re.sub(rb"(?i)content-length: \d+", b"Transfer-Encoding: chunked", head)
            fields = b"Content-Type: text/html\r\nX-Other: 1\r\n"
            answer = head + b"\r\n\r\n%x\r\n%s\r\n0\r\n%s\r\n" % (len(body), body, fields)
        last = answer
        while last.startswith(b"HTTP/1.1 1"):
            last = last.partition(b"\r\n\r\n")[2]
        status = last[9:12].decode()
        kind = ("list" if self.command == "GET" else "post") if status == "200" else status
        if answer and ARGS.behind and ARGS.behind_to in ("all", kind):
            with open(ARGS.behind, "rb") as f:
                answer += f.read()
        self.wfile.write(answer)

    do_GET = do_POST = do_HEAD = do_PUT = _in_one_piece


def watch_parent():
    """Exit when the test process that started this server ends (it holds our stdin)."""
    def run():
        try:
            while sys.stdin.buffer.read(1024):
                pass
        finally:
            os._exit(0)
    threading.Thread(target=run, daemon=True).start()


class Server(ThreadingHTTPServer):
    # (--one: the ports of the connections that are open, and the others)
    open = set()
    others = []

    def process_request(self, request, client_address):
        log(f"{client_address[1]}", ".came")
        if ARGS.one == "queue":
            return self.process_request_thread(request, client_address)
        # (the end of the one before may be on its way)
        for _ in range(20):
            if not (ARGS.one and self.open):
                break
            time.sleep(0.01)
        else:
            if ARGS.one == "mute":
                return self.others.append(request)
            log(f"{client_address[1]}", ".ended")
            return request.close()
        self.open.add(client_address[1])
        super().process_request(request, client_address)

    def process_request_thread(self, request, client_address):
        try:
            super().process_request_thread(request, client_address)
        finally:
            self.open.discard(client_address[1])
            log(f"{client_address[1]}", ".ended")

    def server_bind(self):
        if ARGS.small_window:
            self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
            if hasattr(socket, "TCP_MAXSEG") and sys.platform == "linux":
                # (the client's own buffer has room for so many segments, and those of 127.0.0.1 are large)
                self.socket.setsockopt(socket.IPPROTO_TCP, socket.TCP_MAXSEG, 1000)
        # (HTTPServer asks for this computer's name, which can take half a minute on macOS)
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


def main():
    global ARGS
    p = argparse.ArgumentParser()
    p.add_argument("--git", required=True)
    p.add_argument("--root", required=True)
    p.add_argument("--user")
    p.add_argument("--password", default="")
    p.add_argument("--second-user", help="another account that is let in")
    p.add_argument("--second-password", default="")
    p.add_argument("--only-user", help="the one account that may read; the others get --otherwise")
    p.add_argument("--otherwise", type=int, default=404)
    p.add_argument("--lfs", action="store_true", help="serve Git LFS below every .../info/lfs/")
    p.add_argument("--tls-cert")
    p.add_argument("--tls-key")
    p.add_argument("--tls-version", help="the only version of TLS that the server speaks, such as 1.1")
    p.add_argument("--log")
    p.add_argument("--close-silently", action="store_true")
    p.add_argument("--close-late", type=float, default=0, help="milliseconds between the last answer and the close")
    p.add_argument("--lose-push", type=int, default=0, help="so many pushes are read, get no answer, and Git gets none of them")
    p.add_argument("--late-push", type=float, default=0, help="the first push gets no answer, and Git gets it so many seconds later")
    p.add_argument("--next-push-waits", type=float, default=0, help="seconds before Git gets a push after the first")
    p.add_argument("--next-list-waits", type=float, default=0, help="seconds before a list after a push")
    p.add_argument("--one-byte", action="store_true", help="the answer to a push that was taken is one byte")
    p.add_argument("--hang-post", action="store_true")
    p.add_argument("--plain-status", type=int, help="the answer to every request that is let in, without asking first")
    p.add_argument("--idle-ms", type=int)
    p.add_argument("--push-status", type=int, help="the answer to every request that carries a push")
    for name in ("--say-close", "--http-1-0", "--stray", "--drop-push", "--open-list"):
        p.add_argument(name, action="store_true")
    p.add_argument("--hang-up-on", choices=["GET", "POST"])
    for name in ("always", "unread", "signed", "then-silent"):
        p.add_argument(f"--hang-up-{name}", action="store_true")
    p.add_argument("--endless-question", action="store_true")
    p.add_argument("--take-of-push")
    p.add_argument("--hang-up-saying", choices=["nonsense", "half"])
    p.add_argument("--reset", choices=["connection", "request", "answer"])
    p.add_argument("--refuse-unread", type=int)
    p.add_argument("--refuse-hard", action="store_true")
    p.add_argument("--refuse-lost", action="store_true")
    p.add_argument("--asks-after-push", action="store_true")
    p.add_argument("--refuse-in-pack", type=int)
    p.add_argument("--refuse-at", type=int)
    p.add_argument("--refuse-late", type=float, default=0)
    p.add_argument("--refuse-cut", type=int)
    p.add_argument("--refuse-fetch", type=int)
    p.add_argument("--small-window", action="store_true")
    p.add_argument("--stray-status", type=int)
    p.add_argument("--slow-push", type=float)
    p.add_argument("--answer-first", action="store_true")
    p.add_argument("--answer-late", type=float, default=0)
    p.add_argument("--pack-status", type=int)
    p.add_argument("--push-type")
    p.add_argument("--interim", type=lambda text: text.split("|"))
    p.add_argument("--interim-times", type=int, default=1)
    p.add_argument("--interim-every", type=float, default=0)
    p.add_argument("--end", choices=["close", "cut-length", "cut-chunk", "cut-close"])
    p.add_argument("--end-of", choices=["list", "rest"])
    p.add_argument("--cut", type=int, default=4)
    p.add_argument("--behind")
    p.add_argument("--behind-to", default="all")
    p.add_argument("--list-status", type=int)
    p.add_argument("--trailers", action="store_true")
    p.add_argument("--question-text", type=int, default=0)
    p.add_argument("--two-steps", action="store_true")
    p.add_argument("--by-operation", action="store_true")
    p.add_argument("--hold-at")
    p.add_argument("--then")
    p.add_argument("--list-type")
    p.add_argument("--objects-type")
    p.add_argument("--distance", type=float, default=0)
    p.add_argument("--one", choices=["closed", "mute", "queue"])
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
    if ARGS.http_1_0:
        Handler.protocol_version = "HTTP/1.0"
    if ARGS.refuse_at is not None:
        Handler.rbufsize = 0  # (no more than was asked for)
    watch_parent()
    server = Server(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    if ARGS.tls_cert:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(ARGS.tls_cert, ARGS.tls_key)
        if ARGS.tls_version:
            # (OpenSSL 3 signs nothing for the old versions on its usual level)
            context.set_ciphers("ALL:@SECLEVEL=0")
            only = ssl.TLSVersion["TLSv" + ARGS.tls_version.replace(".", "_").removesuffix("_0")]
            context.minimum_version = context.maximum_version = only
        server.socket = context.wrap_socket(server.socket, server_side=True,
                                             do_handshake_on_connect=not (ARGS.distance or ARGS.one))
    print(f"READY {server.server_address[1]}", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    sys.exit(0)


if __name__ == "__main__":
    main()
