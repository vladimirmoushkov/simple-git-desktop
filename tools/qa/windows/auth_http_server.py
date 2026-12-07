"""Simulated authenticated Git HTTP server for QA (127.0.0.1 only).

Serves the bare repositories under --root through `git http-backend` (smart HTTP) and requires HTTP basic
authentication with the given user and password. Every request is logged to --log with method, path, status and
whether credentials were supplied (never the password). Optional --delay seconds before answering upload-pack /
receive-pack POSTs (to test Cancel on a slow network operation).
"""
import argparse, base64, os, subprocess, sys, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

p = argparse.ArgumentParser()
p.add_argument('--root', required=True)
p.add_argument('--port', type=int, default=0)
p.add_argument('--user', default='qa')
p.add_argument('--password', default='s3cret-qa')
p.add_argument('--backend', required=True)
p.add_argument('--log', required=True)
p.add_argument('--portfile', required=True)
p.add_argument('--delay', type=float, default=0.0)
a = p.parse_args()
expected = 'Basic ' + base64.b64encode(f'{a.user}:{a.password}'.encode()).decode()


def log(line):
    with open(a.log, 'a', encoding='utf-8') as f:
        f.write(time.strftime('%H:%M:%S ') + line + '\n')


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def handle_any(self, method):
        auth = self.headers.get('Authorization')
        path, _, query = self.path.partition('?')
        if auth != expected:
            log(f'{method} {self.path} -> 401 (credentials {"wrong" if auth else "absent"})')
            self.send_response(401)
            self.send_header('WWW-Authenticate', 'Basic realm="simplegit-qa"')
            self.send_header('Content-Length', '0')
            self.end_headers()
            return
        length = int(self.headers.get('Content-Length') or 0)
        body = self.rfile.read(length) if length else b''
        if method == 'POST' and a.delay:
            time.sleep(a.delay)
        env = dict(os.environ)
        env.update({
            'GIT_PROJECT_ROOT': a.root, 'GIT_HTTP_EXPORT_ALL': '1', 'REQUEST_METHOD': method, 'PATH_INFO': path,
            'QUERY_STRING': query, 'CONTENT_TYPE': self.headers.get('Content-Type', ''), 'CONTENT_LENGTH': str(len(body)),
            'REMOTE_USER': a.user, 'REMOTE_ADDR': '127.0.0.1', 'GIT_HTTP_MAX_REQUEST_BUFFER': '100M',
            'HTTP_CONTENT_ENCODING': self.headers.get('Content-Encoding', ''), 'HTTP_GIT_PROTOCOL': self.headers.get('Git-Protocol', ''),
        })
        out = subprocess.run([a.backend], input=body, capture_output=True, env=env).stdout
        head, _, payload = out.partition(b'\r\n\r\n')
        if not _:
            head, _, payload = out.partition(b'\n\n')
        status = 200
        headers = []
        for line in head.decode('latin-1').splitlines():
            k, _, v = line.partition(':')
            if k.lower() == 'status':
                status = int(v.strip().split()[0])
            elif k:
                headers.append((k, v.strip()))
        self.send_response(status)
        for k, v in headers:
            self.send_header(k, v)
        self.send_header('Content-Length', str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)
        log(f'{method} {self.path} -> {status} (authenticated)')

    def do_GET(self):
        self.handle_any('GET')

    def do_POST(self):
        self.handle_any('POST')


srv = ThreadingHTTPServer(('127.0.0.1', a.port), Handler)
with open(a.portfile, 'w') as f:
    f.write(str(srv.server_address[1]))
log(f'listening on 127.0.0.1:{srv.server_address[1]} root {a.root}')
srv.serve_forever()
