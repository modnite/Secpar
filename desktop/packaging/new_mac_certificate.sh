#!/bin/sh
# new_mac_certificate.sh <out.p12> <password>: a self-signed code signing certificate, good for 30 years.
# Made once. Losing the key means that everybody allows the microphone and keyboard once more.
set -eu
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cat > "$work/config" <<'CONFIG'
[req]
distinguished_name = name
x509_extensions = use
prompt = no
[name]
CN = Secpar
[use]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
CONFIG
openssl req -x509 -newkey rsa:2048 -sha256 -nodes -days 10950 -config "$work/config" -keyout "$work/key" -out "$work/cert"
# The Mac's keychain reads only the older encryption. LibreSSL has no other and no such option.
legacy=
if openssl pkcs12 -help 2>&1 | grep -q -- -legacy; then legacy=-legacy; fi
openssl pkcs12 -export $legacy -name Secpar -inkey "$work/key" -in "$work/cert" -out "$1" -passout "pass:$2"
