"""Probe, not for joining: an HTTPS server that is some milliseconds away, for ahead_probe.rs.

A connection takes the way there and back once for TCP and once for TLS, and a request once more. Each connection has a thread of its
own from the start, so that several can begin at the same time. A line for everything that happens: `<seconds> <connection> <what>`.
"""
import select
import socket
import ssl
import sys
import threading
import time

DISTANCE = float(sys.argv[3]) / 1000
SAID = threading.Lock()


def say(number, what):
    with SAID:
        print(f"{time.time():.6f} {number} {what}", flush=True)


def serve(plain, number, context):
    say(number, "accepted")
    plain.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    try:
        time.sleep(DISTANCE)
        select.select([plain], [], [])
        say(number, "hello")
        time.sleep(DISTANCE)
        with context.wrap_socket(plain, server_side=True) as connection:
            say(number, "tls")
            read = connection.makefile("rb")
            while True:
                head = b""
                while not head.endswith(b"\r\n\r\n"):
                    line = read.readline()
                    if not line:
                        return
                    head += line
                path = head.split(b" ")[1].decode()
                close = b"connection: close" in head.lower()
                say(number, f"request {path}{' close' if close else ''}")
                time.sleep(DISTANCE)
                if path == "/401":
                    answer = b'HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm="x"\r\nContent-Length: 0\r\n'
                    body = b""
                else:
                    body = b"x" * 1000
                    answer = b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n"
                connection.sendall(answer + (b"Connection: close\r\n" if close else b"") + b"\r\n" + body)
                if close:
                    return
    except (OSError, ValueError) as error:
        say(number, f"error {type(error).__name__}")
    finally:
        say(number, "end")
        plain.close()


def main():
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(sys.argv[1], sys.argv[2])
    listener = socket.create_server(("127.0.0.1", 0), backlog=50)
    print(f"READY {listener.getsockname()[1]}", flush=True)
    number = 0
    while True:
        plain, _ = listener.accept()
        number += 1
        threading.Thread(target=serve, args=(plain, number, context), daemon=True).start()


main()
