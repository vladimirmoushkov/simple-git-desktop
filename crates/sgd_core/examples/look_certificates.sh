#!/usr/bin/env bash
# Probe, not for joining: look_certificates.sh <new folder>: the certificates of look_probe.rs, each as .pem, .der and .key. `known` is
# signed by the authority ca.pem, and the others by themselves.
set -euo pipefail
mkdir "$1" && cd "$1"
export MSYS2_ARG_CONV_EXCL='*'
cat > conf <<'C'
[req]
distinguished_name = name
[name]
[ca]
default_ca = one
[one]
database = index
new_certs_dir = .
serial = serial
default_md = sha256
policy = any
unique_subject = no
[any]
commonName = supplied
[ca_ext]
basicConstraints = critical,CA:TRUE
[server_ext]
basicConstraints = critical,CA:FALSE
extendedKeyUsage = serverAuth
subjectAltName = DNS:localhost,IP:127.0.0.1,DNS:server.example.test
[name_ext]
basicConstraints = critical,CA:FALSE
extendedKeyUsage = serverAuth
subjectAltName = DNS:another.example
[clients_ext]
basicConstraints = critical,CA:FALSE
extendedKeyUsage = clientAuth
subjectAltName = DNS:localhost,IP:127.0.0.1
C
: > index
# (the first part of the serial number: no two runs have the same one)
openssl rand -hex 8 > serial
from=$(date -u -d '1 day ago' +%Y%m%d%H%M%SZ) to=$(date -u -d '2 days' +%Y%m%d%H%M%SZ)

# one <name> <common name> <extensions> <from> <to> [<the signer's name>]
one() {
  openssl req -config conf -newkey rsa:2048 -nodes -subj "/CN=$2" -keyout "$1.key" -out "$1.csr" 2> /dev/null
  if [ -n "${6:-}" ]; then signer=(-cert "$6.pem" -keyfile "$6.key"); else signer=(-selfsign -keyfile "$1.key"); fi
  openssl ca -config conf -batch -notext -in "$1.csr" -out "$1.pem" -extensions "$3" -startdate "$4" -enddate "$5" "${signer[@]}" 2> said \
    || { cat said; exit 1; }
  openssl x509 -in "$1.pem" -outform DER -out "$1.der"
  openssl dgst -sha256 -binary "$1.der" > "$1.sha256"
}
one ca sgd-look-ca ca_ext "$from" "$to"
one known localhost server_ext "$from" "$to" ca
one a localhost server_ext "$from" "$to"
one b localhost server_ext "$from" "$to"
one expired localhost server_ext 20200101000000Z 20210101000000Z
one name another.example name_ext "$from" "$to"
one clients localhost clients_ext "$from" "$to"
openssl verify -CAfile ca.pem known.pem
if openssl x509 -in expired.pem -noout -checkend 0; then echo "it has not expired"; exit 1; fi
if cmp a.der b.der; then echo "the two are the same"; exit 1; fi
