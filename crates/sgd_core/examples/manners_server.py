"""Probe, not for joining: an HTTP or HTTPS server that deals with connections in one of several manners, for manners_probe.rs.

    manners_server.py <manner> <milliseconds away> <certificate or -> <key or ->

A connection takes the way there and back once for TCP and once for TLS, and a request once more. A line for everything that happens:
`<seconds> <connection> <what>`. The manners:

- all: each connection has a thread of its own.
- single: one thread for all of them, one connection after the other.
- one: while there is a connection, any other is accepted and closed at once.
- refuse: while there is a connection, nobody listens.
- spare: as `all`, and a connection without a request is closed 1 s after it came.
- mute: as `all`, and a connection that comes while there is another one is never answered.
- proxy, proxy-basic: a proxy that opens tunnels (CONNECT) or passes GET on by itself; the second one asks for a sign-in (Basic, a:b).
"""
import base64
import select
import socket
import ssl
import sys
import threading
import time

MANNER = sys.argv[1]
DISTANCE = float(sys.argv[2]) / 1000
SAID = threading.Lock()
OPEN = set()
FREE = threading.Lock()
LISTENER, PORT = None, 0


def say(number, what):
    with SAID:
        print(f"{time.time():.6f} {number} {what}", flush=True)


def head_of(read):
    head = b""
    while not head.endswith(b"\r\n\r\n"):
        line = read.readline()
        if not line:
            return None
        head += line
    return head


def release(number):
    """The connection counts no more. (Said before its last bytes go: the client may come again as soon as it has them.)"""
    global LISTENER
    with FREE:
        if number not in OPEN:
            return
        OPEN.discard(number)
        if MANNER == "refuse":
            LISTENER = socket.socket()
            if sys.platform != "win32":
                LISTENER.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            LISTENER.bind(("127.0.0.1", PORT))
            LISTENER.listen(200)


def answers(connection, number):
    read = connection.makefile("rb")
    while True:
        if MANNER == "spare" and not select.select([connection], [], [], 1)[0]:
            say(number, "closed, nothing asked")
            return
        head = head_of(read)
        if head is None:
            return
        path = head.split(b" ")[1].decode()
        close = b"connection: close" in head.lower()
        say(number, f"request {path}{' close' if close else ''}")
        time.sleep(DISTANCE)
        if path == "/slow":
            time.sleep(1.5)
        if path.endswith("/401"):
            answer, body = b'HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm="x"\r\nContent-Length: 0\r\n', b""
        else:
            answer, body = b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n", b"x" * 1000
        if close:
            release(number)
        connection.sendall(answer + (b"Connection: close\r\n" if close else b"") + b"\r\n" + body)
        if close:
            return


def tunnel(connection, number):
    """A proxy: CONNECT opens a tunnel. `a:b` in the head of the request is the sign-in."""
    read = connection.makefile("rb", buffering=0)
    known = b"proxy-authorization: basic " + base64.b64encode(b"a:b").lower()
    while True:
        head = head_of(read)
        if head is None:
            return
        verb, target = head.split(b" ")[:2]
        signed = known in head.lower()
        say(number, f"{verb.decode()} {'with' if signed else 'without'} a sign-in")
        if MANNER == "proxy-basic" and not signed:
            connection.sendall(b'HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm="p"\r\n'
                               b"Content-Length: 0\r\n\r\n")
            continue
        port = int(target.rsplit(b":", 1)[1].split(b"/")[0])
        with socket.create_connection(("127.0.0.1", port)) as there:
            if verb == b"CONNECT":
                connection.sendall(b"HTTP/1.1 200 OK\r\n\r\n")
            else:
                there.sendall(head)
            sides = {connection: there, there: connection}
            while True:
                for side in select.select(list(sides), [], [])[0]:
                    data = side.recv(65536)
                    if not data:
                        return
                    sides[side].sendall(data)


def serve(plain, number, context):
    try:
        plain.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        if MANNER.startswith("proxy"):
            tunnel(plain, number)
            return
        time.sleep(DISTANCE)
        if not context:
            answers(plain, number)
            return
        if MANNER == "spare" and not select.select([plain], [], [], 1)[0]:
            return
        select.select([plain], [], [])
        say(number, "hello")
        time.sleep(DISTANCE)
        plain.settimeout(20)
        with context.wrap_socket(plain, server_side=True) as connection:
            say(number, "tls")
            answers(connection, number)
    except (OSError, ValueError) as error:
        say(number, f"error {type(error).__name__}")
    finally:
        say(number, "end")
        release(number)
        plain.close()


def main():
    global LISTENER, PORT
    context = None
    if sys.argv[3] != "-":
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(sys.argv[3], sys.argv[4])
    LISTENER = socket.create_server(("127.0.0.1", 0), backlog=200)
    PORT = LISTENER.getsockname()[1]
    print(f"READY {PORT}", flush=True)
    number = 0
    while True:
        plain, _ = LISTENER.accept()
        number += 1
        say(number, "accepted")
        with FREE:
            is_first = not OPEN
            if MANNER == "one" and not is_first:
                say(number, "closed at once")
                plain.close()
                continue
            if MANNER == "mute" and not is_first:
                # (kept, so that it stays open)
                threading.Thread(target=lambda held=plain: time.sleep(60) or held.close(), daemon=True).start()
                continue
            OPEN.add(number)
        if MANNER == "single":
            serve(plain, number, context)
        elif MANNER == "refuse":
            LISTENER.close()
            serve(plain, number, context)
        else:
            threading.Thread(target=serve, args=(plain, number, context), daemon=True).start()


main()
