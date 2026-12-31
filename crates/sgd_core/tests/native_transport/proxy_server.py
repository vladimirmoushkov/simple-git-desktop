#!/usr/bin/env python3
"""Disposable logging HTTP proxy for the network-library spikes (harness side). Listens on 127.0.0.1 only.

  python -I proxy_server.py --log FILE

Prints `READY <port>`. Handles CONNECT (tunnels bytes both ways) and plain absolute-URI requests (forwards them).
Every request line is appended to --log, so a spike can tell whether a client used the proxy.
With --auth basic:USER:PASSWORD or --auth negotiate every request without the right Proxy-Authorization is answered 407
(Basic, or the Negotiate and NTLM challenges of a corporate proxy), and the log gets an `AUTH <scheme>` line for every
request that carries one (the scheme only, never the value), so a test can tell what a client sent on its own.
With --open-list it asks only for the sign-in of a push, or with --asks-for git-upload-pack of a question for objects. With --cert and --key it speaks TLS itself (an https proxy). With --log-heads every request head goes to `<log>.heads`, one
JSON list a line: the number of the connection, then the lines as they came (with the sign-in: test values only). With
--keep-alive a connection stays open after a forwarded request and after a 407; with --close-silently it is closed, and the
answer does not say so; with --close-late MS too, that long after the answer. --map-port FROM:TO sends a fictional name's port
elsewhere, so an address without a port (80, 443) can be served. With --silent-after-an-end it says nothing to a CONNECT any more
once a server has ended its tunnel before the client did, and logs `STALL`. Forwarded requests get a `Via` line: a server that sees none
was reached without the proxy. For native_push_connection/at_its_end.rs: --behind FILE, --behind-late MS.
Targets are limited to loopback. Names given with --map-host (fictional, e.g. git.example.test) and 127.0.0.2 are
forwarded to 127.0.0.1, so a client can be pointed at a non-loopback name without any DNS lookup.
"""
import argparse
import base64
import json
import os
import select
import socket
import ssl
import sys
import threading
import time

ARGS = None
LOCK = threading.Lock()
COUNT = [0]
SERVER_ENDED_ONE = threading.Event()


def log(line):
    with LOCK, open(ARGS.log, "a", encoding="utf-8") as f:
        f.write(line + "\n")


def pump(src, dst, at_end=lambda: None):
    try:
        while True:
            data = src.recv(65536)
            if not data:
                break
            dst.sendall(data)
    except Exception:
        pass
    finally:
        at_end()
        try:
            dst.shutdown(socket.SHUT_WR)
        except Exception:
            pass


def relay(conn, upstream):
    """Both ways in one thread: a TLS connection must not be read and written at the same time."""
    try:
        while True:
            ready = [conn] if conn.pending() else select.select([conn, upstream], [], [])[0]
            for src, dst in ((conn, upstream), (upstream, conn)):
                if src in ready:
                    data = src.recv(65536)
                    if not data:
                        return
                    dst.sendall(data)
    except Exception:
        pass
    finally:
        for each in (conn, upstream):
            each.close()


def read_body(conn, head, rest):
    """The body of the request whose head this is, as it came, and what follows it."""
    fields = {k.strip().lower(): v.strip() for k, _, v in (l.partition(":") for l in head.split("\r\n")[1:])}

    def more():
        chunk = conn.recv(65536)
        if not chunk:
            raise EOFError
        return chunk

    if "chunked" in fields.get("transfer-encoding", "").lower():
        at = 0
        while True:
            while b"\r\n" not in rest[at:]:
                rest += more()
            end = rest.index(b"\r\n", at)
            size = int(rest[at:end].split(b";")[0], 16)
            at = end + 2 + size + 2
            while len(rest) < at:
                rest += more()
            if size == 0:
                return rest[:at], rest[at:]
    length = int(fields.get("content-length") or 0)
    while len(rest) < length:
        rest += more()
    return rest[:length], rest[length:]


def read_head(conn, data=b""):
    while b"\r\n\r\n" not in data:
        chunk = conn.recv(4096)
        if not chunk:
            return None, b""
        data += chunk
    head, _, rest = data.partition(b"\r\n\r\n")
    return head.decode("latin-1"), rest


# (what --interim says before the proxy's own answers: "not yet", with fields that are not the answer's)
INTERIM = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nContent-Length: 7\r\nConnection: close\r\n\r\n"
LOOPBACK = ("127.0.0.1", "localhost", "[::1]")


def upstream_host(host):
    if host in LOOPBACK:
        return host.strip("[]")
    if host == "127.0.0.2" or host in ARGS.map_host:
        return "127.0.0.1"
    return None


def mapped(host, port):
    """The real port behind a port of a fictional name."""
    if host in ARGS.map_host:
        for pair in ARGS.map_port:
            before, _, after = pair.partition(":")
            if port == before:
                return int(after)
    return int(port)


def authorised(head):
    """True when the request carries the credentials of --auth; logs the scheme of any Proxy-Authorization."""
    for line in head.split("\r\n")[1:]:
        name, _, value = line.partition(":")
        if name.strip().lower() == "proxy-authorization":
            scheme, _, token = value.strip().partition(" ")
            log(f"AUTH {scheme}")
            if ARGS.auth.startswith("basic:"):
                wanted = base64.b64encode(ARGS.auth[len("basic:"):].encode()).decode()
                return scheme.lower() == "basic" and token.strip() == wanted
    return False


def handle(conn):
    with LOCK:
        COUNT[0] += 1
        number = COUNT[0]
    try:
        if ARGS.cert:
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(ARGS.cert, ARGS.key)
            if ARGS.tls_1_2:
                context.maximum_version = ssl.TLSVersion.TLSv1_2
            conn = context.wrap_socket(conn, server_side=True)
        rest = b""
        while rest is not None:
            rest = handle_one(conn, number, rest)
    except (EOFError, OSError):
        conn.close()


def handle_one(conn, number, data):
    """One request. What came after it when the connection goes on, or None when it is over."""
    head, rest = read_head(conn, data)
    if head is None:
        conn.close()
        return None
    first = head.split("\r\n")[0]
    log(first)
    if ARGS.log_heads:
        with LOCK, open(ARGS.log + ".heads", "a", encoding="utf-8") as f:
            f.write(json.dumps([str(number), *head.split("\r\n")]) + "\n")
    asks = ARGS.auth and not (ARGS.open_list and not (first.startswith("POST ") and f"/{ARGS.asks_for} " in first))
    if asks and not authorised(head):
        challenge = (
            ["Proxy-Authenticate: Basic realm=\"test\""]
            if ARGS.auth.startswith("basic:")
            else ["Proxy-Authenticate: Negotiate", "Proxy-Authenticate: NTLM"]
        )
        log("REPLY 407")
        conn.sendall(INTERIM if ARGS.interim else b"")
        reply = ["HTTP/1.1 407 Proxy Authentication Required", *challenge, "Content-Length: 0"]
        if ARGS.keep_alive:
            _, rest = read_body(conn, head, rest)
            conn.sendall(("\r\n".join(reply) + "\r\n\r\n").encode("latin-1"))
            return rest
        if not ARGS.close_silently:
            reply += ["Connection: close"]
        conn.sendall(("\r\n".join(reply) + "\r\n\r\n").encode("latin-1"))
        time.sleep(ARGS.close_late / 1000)
        conn.close()
        return None
    method, target, _ = first.split(" ", 2)
    if method == "CONNECT":
        if ARGS.silent_after_an_end and SERVER_ENDED_ONE.is_set():
            log("STALL after the CONNECT that follows the closed connection")
            time.sleep(3600)
        host, _, port = target.rpartition(":")
        up = upstream_host(host)
        if up is None:
            conn.sendall(b"HTTP/1.1 403 Forbidden\r\n\r\n")
            conn.close()
            return None
        upstream = socket.create_connection((up, mapped(host, port)))
        conn.sendall(INTERIM if ARGS.interim else b"")
        behind = b""
        if ARGS.behind:
            with open(ARGS.behind, "rb") as f:
                behind = f.read()
        conn.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n" + (b"" if ARGS.behind_late else behind))
        if ARGS.behind_late:
            time.sleep(ARGS.behind_late / 1000)
            conn.sendall(behind)
        if rest:
            upstream.sendall(rest)
        if ARGS.cert:
            relay(conn, upstream)
            return None
        client_ended = threading.Event()

        def server_ended():
            if not client_ended.is_set():
                SERVER_ENDED_ONE.set()

        threading.Thread(target=pump, args=(upstream, conn, server_ended), daemon=True).start()
        pump(conn, upstream, client_ended.set)
        return None
    # plain forward: http://host:port/path
    if not target.startswith("http://"):
        conn.sendall(b"HTTP/1.1 400 Bad Request\r\n\r\n")
        conn.close()
        return None
    hostport, _, path = target[len("http://"):].partition("/")
    host, _, port = hostport.rpartition(":")
    if not host:
        host, port = hostport, "80"
    up = upstream_host(host)
    if up is None:
        conn.sendall(b"HTTP/1.1 403 Forbidden\r\n\r\n")
        conn.close()
        return None
    upstream = socket.create_connection((up, mapped(host, port)))
    lines = head.split("\r\n")
    lines[0] = f"{method} /{path} {first.rsplit(' ', 1)[1]}"
    # One request per proxy connection: ask the server to close afterwards, so every request is logged here.
    lines = [l for l in lines if not l.lower().startswith(("proxy-", "connection:"))] + ["Via: 1.1 sgd-test", "Connection: close"]
    # The body whole, then the answer whole (the server closes): it has a length of its own.
    body, rest = read_body(conn, head, rest)
    upstream.sendall(("\r\n".join(lines) + "\r\n\r\n").encode("latin-1") + body)
    answer = b""
    while chunk := upstream.recv(65536):
        answer += chunk
    upstream.close()
    answer_head, _, payload = answer.partition(b"\r\n\r\n")
    kept = [l for l in answer_head.split(b"\r\n") if not l.lower().startswith(b"connection:")]
    if not ARGS.keep_alive and not ARGS.close_silently:
        kept.append(b"Connection: close")
    conn.sendall(b"\r\n".join(kept) + b"\r\n\r\n" + payload)
    if ARGS.keep_alive:
        return rest
    time.sleep(ARGS.close_late / 1000)
    conn.close()
    return None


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
    p.add_argument("--log", required=True)
    p.add_argument("--map-host", action="append", default=[])
    p.add_argument("--auth", default="")
    p.add_argument("--asks-for", default="git-receive-pack")
    p.add_argument("--map-port", action="append", default=[])
    p.add_argument("--bind", default="127.0.0.1", choices=["127.0.0.1", "127.0.0.2"])
    p.add_argument("--cert")
    p.add_argument("--key")
    p.add_argument("--tls-1-2", action="store_true", help="it speaks TLS 1.2 and nothing newer")
    p.add_argument("--log-heads", action="store_true")
    p.add_argument("--open-list", action="store_true")
    p.add_argument("--keep-alive", action="store_true")
    p.add_argument("--close-silently", action="store_true")
    p.add_argument("--close-late", type=float, default=0)
    p.add_argument("--interim", action="store_true")
    p.add_argument("--silent-after-an-end", action="store_true")
    p.add_argument("--behind")
    p.add_argument("--behind-late", type=float, default=0)
    ARGS = p.parse_args()
    watch_parent()
    listener = socket.socket()
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind((ARGS.bind, 0))
    listener.listen(16)
    print(f"READY {listener.getsockname()[1]}", flush=True)
    while True:
        client, _ = listener.accept()
        threading.Thread(target=handle, args=(client,), daemon=True).start()


if __name__ == "__main__":
    main()
