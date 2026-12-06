#!/usr/bin/env python3
"""Simulated HTTP Git server for QA (container loopback only): serves the repositories under ROOT through
`git http-backend` (CGI) and requires HTTP basic authentication for every request.
    http-git-server.py ROOT PORT USER PASSWORD [LOG]
"""
import base64, http.server, os, subprocess, sys

root, port, user, password = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4]
log = open(sys.argv[5] if len(sys.argv) > 5 else os.devnull, "a", buffering=1)
expected = "Basic " + base64.b64encode(f"{user}:{password}".encode()).decode()


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.0"

    def log_message(self, fmt, *args):
        log.write("%s %s\n" % (self.address_string(), fmt % args))

    def handle_any(self):
        if self.headers.get("Authorization") != expected:
            log.write(f"401 {self.command} {self.path} auth={'present' if self.headers.get('Authorization') else 'none'}\n")
            self.send_response(401)
            self.send_header("WWW-Authenticate", 'Basic realm="qa"')
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        path, _, query = self.path.partition("?")
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else b""
        env = dict(os.environ, GIT_PROJECT_ROOT=root, GIT_HTTP_EXPORT_ALL="1", REQUEST_METHOD=self.command,
                   PATH_INFO=path, QUERY_STRING=query, CONTENT_TYPE=self.headers.get("Content-Type", ""),
                   CONTENT_LENGTH=str(len(body)), REMOTE_USER=user, REMOTE_ADDR="127.0.0.1",
                   HTTP_GIT_PROTOCOL=self.headers.get("Git-Protocol", ""),
                   HTTP_CONTENT_ENCODING=self.headers.get("Content-Encoding", ""))
        out = subprocess.run(["git", "http-backend"], input=body, env=env, capture_output=True).stdout
        head, _, rest = out.partition(b"\r\n\r\n")
        if not _:
            head, _, rest = out.partition(b"\n\n")
        status = 200
        headers = []
        for line in head.decode("latin-1").splitlines():
            name, _, value = line.partition(":")
            if name.lower() == "status":
                status = int(value.strip().split()[0])
            elif name:
                headers.append((name, value.strip()))
        self.send_response(status)
        for name, value in headers:
            self.send_header(name, value)
        self.send_header("Content-Length", str(len(rest)))
        self.end_headers()
        self.wfile.write(rest)
        log.write(f"{status} {self.command} {path}\n")

    do_GET = do_POST = handle_any


http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
