#!/usr/bin/env python3
"""Disposable logging HTTP proxy for the network-library spikes (harness side). Listens on 127.0.0.1 only.

  python -I proxy_server.py --log FILE

Prints `READY <port>`. Handles CONNECT (tunnels bytes both ways) and plain absolute-URI requests (forwards them).
Every request line is appended to --log, so a spike can tell whether a client used the proxy.
With --auth basic:USER:PASSWORD or --auth negotiate every request without the right Proxy-Authorization is answered 407
(Basic, or the Negotiate and NTLM challenges of a corporate proxy), and the log gets an `AUTH <scheme>` line for every
request that carries one (the scheme only, never the value), so a test can tell what a client sent on its own.
Targets are limited to loopback. Names given with --map-host (fictional, e.g. git.example.test) and 127.0.0.2 are
forwarded to 127.0.0.1, so a client can be pointed at a non-loopback name without any DNS lookup.
"""
import argparse
import base64
import os
import socket
import sys
import threading

ARGS = None
LOCK = threading.Lock()


def log(line):
    with LOCK, open(ARGS.log, "a", encoding="utf-8") as f:
        f.write(line + "\n")


def pump(src, dst):
    try:
        while True:
            data = src.recv(65536)
            if not data:
                break
            dst.sendall(data)
    except Exception:
        pass
    finally:
        try:
            dst.shutdown(socket.SHUT_WR)
        except Exception:
            pass


def read_head(conn):
    data = b""
    while b"\r\n\r\n" not in data:
        chunk = conn.recv(4096)
        if not chunk:
            return None, b""
        data += chunk
    head, _, rest = data.partition(b"\r\n\r\n")
    return head.decode("latin-1"), rest


LOOPBACK = ("127.0.0.1", "localhost", "[::1]")


def upstream_host(host):
    if host in LOOPBACK:
        return host.strip("[]")
    if host == "127.0.0.2" or host in ARGS.map_host:
        return "127.0.0.1"
    return None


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
    head, rest = read_head(conn)
    if head is None:
        conn.close()
        return
    first = head.split("\r\n")[0]
    log(first)
    if ARGS.auth and not authorised(head):
        challenge = (
            ["Proxy-Authenticate: Basic realm=\"test\""]
            if ARGS.auth.startswith("basic:")
            else ["Proxy-Authenticate: Negotiate", "Proxy-Authenticate: NTLM"]
        )
        log("REPLY 407")
        reply = ["HTTP/1.1 407 Proxy Authentication Required", *challenge, "Content-Length: 0", "Connection: close"]
        conn.sendall(("\r\n".join(reply) + "\r\n\r\n").encode("latin-1"))
        conn.close()
        return
    method, target, _ = first.split(" ", 2)
    if method == "CONNECT":
        host, _, port = target.rpartition(":")
        up = upstream_host(host)
        if up is None:
            conn.sendall(b"HTTP/1.1 403 Forbidden\r\n\r\n")
            conn.close()
            return
        upstream = socket.create_connection((up, int(port)))
        conn.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")
        if rest:
            upstream.sendall(rest)
        threading.Thread(target=pump, args=(upstream, conn), daemon=True).start()
        pump(conn, upstream)
        return
    # plain forward: http://host:port/path
    if not target.startswith("http://"):
        conn.sendall(b"HTTP/1.1 400 Bad Request\r\n\r\n")
        conn.close()
        return
    hostport, _, path = target[len("http://"):].partition("/")
    host, _, port = hostport.rpartition(":")
    up = upstream_host(host)
    if up is None:
        conn.sendall(b"HTTP/1.1 403 Forbidden\r\n\r\n")
        conn.close()
        return
    upstream = socket.create_connection((up, int(port or 80)))
    lines = head.split("\r\n")
    lines[0] = f"{method} /{path} {first.rsplit(' ', 1)[1]}"
    # One request per proxy connection: ask the server to close afterwards, so every request is logged here.
    lines = [l for l in lines if not l.lower().startswith(("proxy-", "connection:"))] + ["Connection: close"]
    upstream.sendall(("\r\n".join(lines) + "\r\n\r\n").encode("latin-1") + rest)
    threading.Thread(target=pump, args=(upstream, conn), daemon=True).start()
    pump(conn, upstream)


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
    ARGS = p.parse_args()
    watch_parent()
    listener = socket.socket()
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", 0))
    listener.listen(16)
    print(f"READY {listener.getsockname()[1]}", flush=True)
    while True:
        client, _ = listener.accept()
        threading.Thread(target=handle, args=(client,), daemon=True).start()


if __name__ == "__main__":
    main()
