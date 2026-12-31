"""Probe, not for joining: an HTTP or HTTPS server that says what comes on each connection, byte by byte, for look_probe.rs.

    look_server.py <plain | proxy | proxy-signed> <certificate or -> <key or -> <newest version of TLS: 1.2, 1.3 or ->

A line for everything that happens: `<seconds> <connection> <what>`. The paths: /close ends its connection after the answer, /slow answers
after 0.4 s, /steps wants a sign-in in two steps (NTLM, any password), everything else is answered at once.
"""
import base64
import select
import socket
import ssl
import struct
import sys
import threading
import time

SAID = threading.Lock()


def say(number, what):
    with SAID:
        print(f"{time.time():.6f} {number} {what}", flush=True)


class Reader:
    """Heads of requests, and how many bytes have come."""

    def __init__(self, connection, number):
        self.connection, self.number, self.rest, self.count = connection, number, b"", 0

    def head(self):
        while b"\r\n\r\n" not in self.rest:
            data = self.connection.recv(65536)
            if not data:
                return None
            self.count += len(data)
            self.rest += data
        head, _, self.rest = self.rest.partition(b"\r\n\r\n")
        length = [line.split(b":")[1] for line in head.lower().split(b"\r\n") if line.startswith(b"content-length:")]
        while length and len(self.rest) < int(length[0]):
            data = self.connection.recv(65536)
            if not data:
                return None
            self.count += len(data)
            self.rest += data
        self.rest = self.rest[int(length[0]):] if length else self.rest
        return head


def step_of(head):
    for line in head.split(b"\r\n"):
        if line.lower().startswith(b"authorization: ntlm "):
            message = base64.b64decode(line.split(b" ")[2])
            return message[8], message
    return 0, b""


def question(step, message):
    if step != 1:
        return b"NTLM"
    # [MS-NLMP] 2.2.1.2: the flags are the client's, with a target and what is said of it, and without OEM names
    name = "SGD".encode("utf-16-le")
    info = b"".join(struct.pack("<HH", kind, len(name)) + name for kind in (2, 1)) + bytes(4)
    flags = (struct.unpack_from("<I", message, 12)[0] | 0x00820001) & ~0x00000002
    answer = b"NTLMSSP\0" + struct.pack("<IHHII", 2, len(name), len(name), 56, flags) + b"01234567" + bytes(8)
    answer += struct.pack("<HHIBBHBBBB", len(info), len(info), 56 + len(name), 6, 1, 7600, 0, 0, 0, 15) + name + info
    return b"NTLM " + base64.b64encode(answer)


def answers(connection, number, reader):
    signed = False
    while head := reader.head():
        path = head.split(b" ")[1].decode()
        step, message = step_of(head)
        mark = " mark" if b"x-mark: one" in head.lower() else ""
        say(number, f"request {path}{f' step {step}' if step else ''}{mark}")
        body, status, more = b"x" * 1000, b"200 OK", b""
        if path == "/steps":
            signed = signed or step == 3
            if not signed:
                body, status, more = b"", b"401 Unauthorized", b"WWW-Authenticate: " + question(step, message) + b"\r\n"
        if path == "/slow":
            time.sleep(0.4)
        if path == "/close":
            more = b"Connection: close\r\n"
        connection.sendall(b"HTTP/1.1 " + status + b"\r\nContent-Length: %d\r\n" % len(body) + more + b"\r\n" + body)
        if path == "/close":
            return


def tunnel(connection, number, reader):
    while head := reader.head():
        verb, target = head.split(b" ")[:2]
        say(number, f"{verb.decode()}{' mark' if b'x-mark: one' in head.lower() else ''}")
        if sys.argv[1] == "proxy-signed" and b"proxy-authorization:" not in head.lower():
            connection.sendall(b"HTTP/1.1 407 Sign in\r\nProxy-Authenticate: Basic realm=\"probe\"\r\nContent-Length: 0\r\n\r\n")
            continue
        port = int(target.rsplit(b":", 1)[1].split(b"/")[0])
        with socket.create_connection(("127.0.0.1", port)) as there:
            if verb == b"CONNECT":
                connection.sendall(b"HTTP/1.1 200 OK\r\n\r\n")
            else:
                there.sendall(head + b"\r\n\r\n")
            sides = {connection: there, there: connection}
            while True:
                for side in select.select(list(sides), [], [])[0]:
                    data = side.recv(65536)
                    if not data:
                        return
                    sides[side].sendall(data)


def serve(plain, number, context):
    reader = None
    try:
        plain.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        plain.settimeout(30)
        if sys.argv[1].startswith("proxy"):
            reader = Reader(plain, number)
            tunnel(plain, number, reader)
        elif not context:
            reader = Reader(plain, number)
            answers(plain, number, reader)
        else:
            with context.wrap_socket(plain, server_side=True) as connection:
                say(number, f"{connection.version()}{' again' if connection.session_reused else ''}")
                reader = Reader(connection, number)
                answers(connection, number, reader)
    except (OSError, ValueError) as error:
        say(number, f"error {type(error).__name__}")
    finally:
        say(number, f"end, {reader.count if reader else 0} bytes in all")
        plain.close()


def main():
    context = None
    if sys.argv[2] != "-":
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(sys.argv[2], sys.argv[3])
        if sys.argv[4] == "1.2":
            context.maximum_version = ssl.TLSVersion.TLSv1_2
    listener = socket.create_server(("127.0.0.1", 0), backlog=200)
    print(f"READY {listener.getsockname()[1]}", flush=True)
    number = 0
    while True:
        plain, peer = listener.accept()
        number += 1
        say(number, f"accepted {peer[1]}")
        threading.Thread(target=serve, args=(plain, number, context), daemon=True).start()


main()
