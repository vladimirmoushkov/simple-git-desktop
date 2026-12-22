"""Throwaway git:// server for the formats probe: runs the given Git's upload-pack / receive-pack per connection.
python -I mini_daemon.py <git.exe> <base dir> <port>   (127.0.0.1 only)"""
import socket, subprocess, sys, threading, os

GIT, BASE, PORT = sys.argv[1], sys.argv[2], int(sys.argv[3])

def pump(src, dst_write, close):
    try:
        while True:
            data = src(65536)
            if not data:
                break
            dst_write(data)
    except OSError:
        pass
    finally:
        close()

def serve(conn):
    size = int(conn.recv(4), 16)
    body = b""
    while len(body) < size - 4:
        body += conn.recv(size - 4 - len(body))
    request = body.split(b"\0")[0].decode()
    service, path = request.split(" ", 1)
    repo = os.path.join(BASE, path.lstrip("/"))
    cmd = [GIT, service.replace("git-", ""), "--strict", repo] if service == "git-upload-pack" else [GIT, "receive-pack", repo]
    env = dict(os.environ)
    extra = body.split(b"\0")[2:] if b"\0\0" in body else []
    proto = [e.decode() for e in extra if e]
    if proto:
        env["GIT_PROTOCOL"] = ":".join(proto)
    p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=sys.stderr, env=env)
    t = threading.Thread(target=pump, args=(conn.recv, lambda d: (p.stdin.write(d), p.stdin.flush()), lambda: p.stdin.close()))
    t.daemon = True
    t.start()
    pump(p.stdout.read1, conn.sendall, lambda: None)
    p.wait()
    conn.close()

s = socket.socket()
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("127.0.0.1", PORT))
s.listen(8)
print("READY", PORT, flush=True)
while True:
    c, _ = s.accept()
    threading.Thread(target=serve, args=(c,), daemon=True).start()
