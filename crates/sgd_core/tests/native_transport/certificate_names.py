"""certificate_names.py [--git <git>] [--only <part of a host>] -- <client command...>

Which names of a certificate count for which address, asked of any client. The client's command is started once for each row; in it
{address} stands for the https address of a repository, which isn't there, and {proxy} for an http proxy that leads every name to one server
on 127.0.0.1. Both are in ADDRESS and PROXY, too, and the proxy in https_proxy. Every certificate is trusted: SSL_CERT_FILE and GIT_SSL_CAINFO
name the authority that signed them all. So only its names decide. A row is "taken" when a request came to the server through TLS, and "refused"
when the client left before; what the client says is only shown. A table is written, and the program ends with 1 when a row isn't as Git has
it, which is written in the rows below (Git 2.56.1 with OpenSSL). With --git that Git is asked first, and the rows have to agree with it.

A client may refuse more than Git with --may-refuse. It may never take what Git refuses.
"""
import argparse
import os
import re
import resource
import socket
import ssl
import subprocess
import sys
import tempfile
import threading

TAKEN, REFUSED = "taken", "refused"
OTHER = "Q"  # (stands for another byte in the names below)

# The address, the common name, the other names, what Git does. A common name with "+" comes behind a country, an organization and a
# department; "-" is a certificate with an organization and no common name; "a|b" has two common names.
CASES = [
    # other spellings of an address, and names that look like one
    ("127.1", "t", "IP:127.0.0.1", TAKEN), ("127.1", "127.0.0.1", "", TAKEN), ("127.0.0.1", "127.1", "", REFUSED),
    ("127.0.1", "t", "DNS:*.0.1", REFUSED), ("127.0.1", "*.0.1", "", REFUSED), ("127.0.1", "t", "DNS:127.0.1", REFUSED),
    ("127.0.1", "127.0.1", "", REFUSED), ("127.0.0.1.", "t", "IP:127.0.0.1", TAKEN), ("127.0.0.1.", "127.0.0.1", "", TAKEN),
    ("127.0.0.1.", "t", "DNS:*.0.0.1", REFUSED), ("127.0.0.1.", "*.0.0.1", "", REFUSED), ("127.0.0.1.", "t", "DNS:127.0.0.1", REFUSED),
    ("0x7f.0.1", "t", "DNS:*.0.1", REFUSED), ("0x7f.0.1", "t", "IP:127.0.0.1", TAKEN), ("0x7f.0.0x1", "t", "DNS:*.0.0x1", REFUSED),
    ("0177.0.0.1", "t", "IP:127.0.0.1", TAKEN), ("0177.0.0.1", "t", "IP:177.0.0.1", REFUSED), ("2130706433", "t", "IP:127.0.0.1", TAKEN),
    ("2130706433", "t", "DNS:2130706433", REFUSED), ("256.0.0.1", "t", "DNS:*.0.0.1", TAKEN), ("a.0.0.1", "t", "DNS:*.0.0.1", TAKEN),
    ("a.b.1c", "t", "DNS:*.b.1c", TAKEN), ("1.example.test", "t", "DNS:*.example.test", TAKEN),
    # an address that the certificate doesn't have
    ("127.0.0.1", "t", "DNS:localhost", REFUSED), ("127.0.0.1", "t", "IP:127.0.0.2", REFUSED),
    ("127.0.0.1", "127.0.0.1", "IP:127.0.0.2", REFUSED), ("127.0.0.1", "127.0.0.1", "DNS:localhost", REFUSED),
    ("127.0.0.1", "+127.0.0.1", "DNS:localhost", REFUSED), ("127.0.0.1", "t", "DNS:127.0.0.1", REFUSED),
    ("127.0.0.1", "*.0.0.1", "", REFUSED), ("127.0.0.1", "+*.0.0.1", "DNS:localhost", REFUSED),
    ("127.0.0.1", "*", "", REFUSED), ("127.0.0.1", "+*", "DNS:localhost", REFUSED), ("127.0.0.1", "-", "", REFUSED),
    ("127.0.0.1", "t", "", REFUSED), ("127.0.0.1", "t", "email:a@example.test", REFUSED),
    ("[::1]", "t", "DNS:localhost", REFUSED), ("[::1]", "t", "IP:::2", REFUSED), ("[::1]", "t", "IP:127.0.0.1", REFUSED),
    ("[::1]", "+::1", "DNS:localhost", REFUSED), ("[::1]", "*", "", REFUSED),
    ("127.0.0.1", "127.0.0.1Q.other.test", "", REFUSED), ("[::1]", "0:0:0:0:0:0:0:1", "", REFUSED),
    ("[::ffff:127.0.0.1]", "t", "IP:127.0.0.1", REFUSED), ("127.0.0.1", "t", "DNS:*.0.0.1", REFUSED),
    ("[::1]", "t", "DNS:::1", REFUSED),
    # an address that it has
    ("127.0.0.1", "t", "IP:127.0.0.1", TAKEN), ("127.0.0.1", "127.0.0.1", "", TAKEN), ("[::1]", "t", "IP:::1", TAKEN),
    ("[::1]", "::1", "", TAKEN), ("[0:0:0:0:0:0:0:1]", "t", "IP:::1", TAKEN), ("[0:0:0:0:0:0:0:1]", "::1", "", TAKEN),
    ("[::ffff:127.0.0.1]", "t", "IP:::ffff:127.0.0.1", TAKEN), ("[2001:DB8::a]", "t", "IP:2001:db8::a", TAKEN),
    ("[2001:DB8::a]", "2001:db8::a", "", TAKEN),
    # a name that it doesn't have
    ("www.example.test", "t", "DNS:example.test", REFUSED), ("a.www.example.test", "t", "DNS:*.example.test", REFUSED),
    ("www.example.test", "t", "DNS:*.test", REFUSED), ("example.test", "t", "DNS:*.test", REFUSED),
    ("www.example.test", "t", "DNS:*", REFUSED), ("www.example.test", "t", "DNS:www.*", REFUSED),
    ("www.example.test", "t", "DNS:www.*.test", REFUSED), ("www.example.test", "t", "DNS:w*.example.test", REFUSED),
    ("www.example.test", "t", "DNS:*w.example.test", REFUSED),
    ("www.example.test", "www.example.test", "DNS:other.test", REFUSED),
    ("www.example.test", "+www.example.test", "DNS:other.test", REFUSED),
    ("www.example.test", "www.example.test", "IP:127.0.0.1", REFUSED),
    ("www.example.test", "+www.example.test", "IP:127.0.0.1", REFUSED), ("www.example.test", "-", "", REFUSED),
    ("www.example.test", "+t", "", REFUSED), ("www.example.test", "+t", "IP:127.0.0.1", REFUSED),
    ("example.test.", "t", "DNS:*.test", REFUSED), ("example.test", "t", "DNS:*.test.", REFUSED),
    ("example.test.", "t", "DNS:*.test.", REFUSED), ("www.example.test", "t", "DNS:www.example.testQ.other.test", REFUSED),
    ("www.example.test", "t", "DNS:www.example.testQ", REFUSED),
    ("www.example.test", "www.example.testQ.other.test", "", REFUSED),
    ("www.example.test", "+www.example.testQ.other.test", "email:a@example.test", REFUSED),
    ("www.example.test", "www.example.test", "DNS:www.example.testQ.other.test", REFUSED),
    ("xn--bcher-kva.example.test", "t", "DNS:xn--*.example.test", REFUSED),
    ("xn--bcher-kva.example.test", "t", "DNS:xn--b*.example.test", REFUSED),
    ("xn--bcher-kva.example.test", "t", "DNS:*.xn--p1ai", REFUSED), ("www.xn--p1ai", "t", "DNS:*.xn--p1ai", REFUSED),
    ("www.example.test", "t", "IP:127.0.0.1", REFUSED), ("www.example.test", "*.test", "", REFUSED),
    ("example.test", "*.test", "", REFUSED), ("www.example.test", "*", "", REFUSED),
    ("www.example.test", "*.example.test", "DNS:other.test", REFUSED),
    ("www.example.test", "t", "DNS:**.example.test", REFUSED), ("www.example.test", "t", "DNS:*.*.test", REFUSED),
    ("a.www.example.test", "t", "DNS:*.*.example.test", REFUSED),
    ("a.www.example.test", "t", "DNS:a.*.example.test", REFUSED), ("example.test", "t", "DNS:*.example.test", REFUSED),
    ("www.example.test", "t", "DNS:.example.test", REFUSED), ("www.example.test", "t", "DNS:*example.test", REFUSED),
    ("test", "t", "DNS:*", REFUSED), ("www.example.test", "www.example.test|t", "", REFUSED),
    # a name that it has
    ("www.example.test", "t", "DNS:www.example.test", TAKEN), ("www.example.test", "t", "DNS:*.example.test", TAKEN),
    ("www.example.test", "www.example.test", "", TAKEN),
    ("www.example.test", "+www.example.test", "email:a@example.test", TAKEN),
    ("WWW.Example.TEST", "t", "DNS:www.example.test", TAKEN), ("www.example.test", "t", "DNS:WWW.EXAMPLE.TEST", TAKEN),
    ("WWW.Example.TEST", "t", "DNS:*.EXAMPLE.test", TAKEN), ("www.example.test", "WWW.Example.Test", "", TAKEN),
    ("www.example.test.", "t", "DNS:www.example.test", TAKEN), ("www.example.test", "t", "DNS:www.example.test.", TAKEN),
    ("www.example.test.", "t", "DNS:www.example.test.", TAKEN), ("www.example.test.", "t", "DNS:*.example.test", TAKEN),
    ("www.example.test", "t", "DNS:*.example.test.", TAKEN), ("www.example.test.", "www.example.test", "", TAKEN),
    ("xn--bcher-kva.example.test", "t", "DNS:xn--bcher-kva.example.test", TAKEN),
    ("xn--bcher-kva.example.test", "t", "DNS:*.example.test", TAKEN), ("a.b.xn--p1ai", "t", "DNS:*.b.xn--p1ai", TAKEN),
    ("www.example.test", "*.example.test", "", TAKEN), ("test", "t", "DNS:test", TAKEN),
    ("www.example.test", "www.example.test", "URI:https://other.test/", TAKEN),
    ("www.example.test", "+www.example.test", "URI:https://other.test/", TAKEN),
    ("www.example.test", "t|www.example.test", "", TAKEN),
    ("www.example.test", "t", "DNS:other.test,DNS:www.example.test", TAKEN),
    ("www.example.test", "t", "DNS:www.example.test,DNS:other.test", TAKEN),
]


def subject(name):
    if name == "-":
        return ["O=t"]
    if name.startswith("+"):
        return ["C=XX", "O=test", "OU=test", "CN=" + name[1:]]
    return [f"{at}.CN={one}" for at, one in enumerate(name.split("|"))]


def with_other_bytes(cert, authority):
    """Puts the other bytes in, and signs again. Every length stays, so the parts can be put together as they were."""
    der = ssl.PEM_cert_to_DER_cert(open(cert).read())

    def inside(at):
        length, head = der[at + 1], 2
        if length & 0x80:
            head += length & 0x7F
            length = int.from_bytes(der[at + 2:at + head], "big")
        return at + head, at + head + length

    begin, end = inside(0)
    signed = der[begin:inside(begin)[1]]
    changed = signed.replace(b"testQ", b"test\0").replace(b".0.1Q", b".0.1\0")
    assert changed != signed
    signature = subprocess.run(["openssl", "dgst", "-sha256", "-sign", authority + ".key"], input=changed, capture_output=True, check=True).stdout
    assert len(signature) == 256 and der[end - 257] == 0
    whole = der[:begin] + changed + der[begin + len(signed):end - 256] + signature
    open(cert, "w").write(ssl.DER_cert_to_PEM_cert(whole))


def openssl(*arguments):
    subprocess.run(["openssl", *arguments], check=True, capture_output=True)


def make_authority(top):
    authority = top + "/authority"
    with open(authority + ".cnf", "w") as file:
        file.write("[req]\ndistinguished_name=who\nprompt=no\nx509_extensions=more\n[who]\nO=names test authority\n[more]\n"
                   "basicConstraints=critical,CA:true\nsubjectKeyIdentifier=hash\n")
    openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-sha256", "-keyout", authority + ".key", "-out", authority + ".pem",
            "-days", "2", "-config", authority + ".cnf")
    return authority


def certificate(top, key, authority, number, common, names):
    at = f"{top}/{number}"
    with open(at + ".cnf", "w") as file:
        file.write("[req]\ndistinguished_name=who\nprompt=no\nstring_mask=utf8only\n[who]\n")
        file.write("\n".join(subject(common)) + "\n[more]\nbasicConstraints=critical,CA:false\nextendedKeyUsage=serverAuth\n")
        file.write(f"subjectAltName={names}\n" if names else "")
    openssl("req", "-new", "-sha256", "-key", key, "-out", at + ".csr", "-config", at + ".cnf")
    openssl("x509", "-req", "-in", at + ".csr", "-CA", authority + ".pem", "-CAkey", authority + ".key", "-set_serial", str(number + 2),
            "-days", "2", "-sha256", "-extfile", at + ".cnf", "-extensions", "more", "-out", at + ".pem")
    if OTHER in common + names:
        with_other_bytes(at + ".pem", authority)
    return at + ".pem"


class Server:
    """One https server that answers 404, and the proxy that leads to it."""

    def __init__(self):
        self.context, self.requests = None, 0
        self.server, self.proxy = (socket.create_server(("127.0.0.1", 0)) for _ in range(2))
        for listener, serve in ((self.server, self._serve), (self.proxy, self._tunnel)):
            threading.Thread(target=self._accept, args=(listener, serve), daemon=True).start()

    def _accept(self, listener, serve):
        while True:
            connection, _ = listener.accept()
            threading.Thread(target=self._guard, args=(serve, connection), daemon=True).start()

    def _guard(self, serve, connection):
        try:
            serve(connection)
        except OSError:  # (ssl.SSLError is one)
            pass
        finally:
            connection.close()

    def _serve(self, connection):
        with self.context.wrap_socket(connection, server_side=True) as inside:
            request = b""
            while part := inside.recv(4096):
                request += part
                head, end, body = request.partition(b"\r\n\r\n")
                length = re.search(rb"(?i)\r\ncontent-length: *(\d+)", head)
                if end and len(body) >= int(length[1] if length else 0):
                    break
            if request:
                self.requests += 1
                inside.sendall(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")

    def _tunnel(self, connection):
        head = b""
        while b"\r\n\r\n" not in head:
            part = connection.recv(1)
            if not part:
                return
            head += part
        with socket.create_connection(self.server.getsockname()) as there:
            connection.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")

            def pass_on(one, other):
                try:
                    while data := one.recv(4096):
                        other.sendall(data)
                except OSError:
                    pass
                try:
                    other.shutdown(socket.SHUT_WR)
                except OSError:
                    pass

            back = threading.Thread(target=pass_on, args=(there, connection), daemon=True)
            back.start()
            pass_on(connection, there)
            back.join()


def ask(server, command, trusted, top, address):
    proxy = "http://127.0.0.1:%d" % server.proxy.getsockname()[1]
    env = {**os.environ, "SSL_CERT_FILE": trusted, "SSL_CERT_DIR": top, "GIT_SSL_CAINFO": trusted, "GIT_CONFIG_GLOBAL": os.devnull,
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_TERMINAL_PROMPT": "0", "ADDRESS": address, "PROXY": proxy, "https_proxy": proxy,
           "HTTPS_PROXY": proxy, "no_proxy": "", "NO_PROXY": ""}
    command = [part.replace("{address}", address).replace("{proxy}", proxy) for part in command]
    server.requests = 0
    try:
        done = subprocess.run(command, env=env, capture_output=True, text=True, errors="replace", timeout=60, cwd=top,
                              preexec_fn=lambda: resource.setrlimit(resource.RLIMIT_CORE, (1, 1)))
        said = (done.stdout + done.stderr).strip().splitlines()
    except subprocess.TimeoutExpired:
        said = ["stopped after 60 seconds"]
    return TAKEN if server.requests else REFUSED, next((line for line in reversed(said) if line.strip()), "")[-140:]


def main():
    arguments = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    arguments.add_argument("--git")
    arguments.add_argument("--only", default="")
    arguments.add_argument("--may-refuse", action="store_true")
    arguments.add_argument("client", nargs="+")
    options = arguments.parse_args()
    too_much, too_little, not_gits, server = [], [], [], Server()
    with tempfile.TemporaryDirectory() as top:
        key = top + "/key.pem"
        openssl("genrsa", "-out", key, "2048")
        authority = make_authority(top)
        trusted = authority + ".pem"
        print(f"{'Git':8} {'client':8} {'':9} {'address':28} {'common name':32} {'other names':42} what the client said last")
        for number, (host, common, names, gits) in enumerate(CASES):
            if options.only not in host:
                continue
            cert = certificate(top, key, authority, number, common, names)
            server.context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            server.context.load_cert_chain(cert, key)
            row = f"{host:28} {common:32} {names or 'none':42}"
            address = f"https://{host}/a.git"
            if options.git and ask(server, [options.git, "ls-remote", address], trusted, top, address)[0] != gits:
                not_gits.append(f"Git's answer isn't {gits}: {row}")
            answer, said = ask(server, options.client, trusted, top, address)
            print(f"{gits:8} {answer:8} {'DIFFERENT' if answer != gits else '':9} {row} {said}", flush=True)
            if answer != gits:
                (too_much if answer == TAKEN else too_little).append(row)
    print(f"{len(CASES)} rows; taken though Git refuses: {len(too_much)}; refused though Git takes: {len(too_little)}; "
          f"rows that are not Git's: {len(not_gits)}")
    print("\n".join(not_gits))
    return 1 if too_much or not_gits or (too_little and not options.may_refuse) else 0


if __name__ == "__main__":
    sys.exit(main())
