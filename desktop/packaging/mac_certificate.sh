#!/bin/sh
# Puts Secpar's own signing certificate where codesign finds it, and names it in $GITHUB_ENV.
# It is self-signed and free: macOS still warns on the first open, but every build has the same
# identity, so the microphone, camera and Accessibility permissions outlast an update.
# mac_certificate.sh         uses $SECPAR_MAC_CERT (base64 of a .p12) and $SECPAR_MAC_CERT_PASSWORD
# mac_certificate.sh trial   makes one for this run only, to check that signing works
set -eu
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
if [ "${1:-}" = trial ]; then
  SECPAR_MAC_CERT_PASSWORD=trial
  "$(dirname "$0")/new_mac_certificate.sh" "$work/certificate.p12" trial
elif [ -z "${SECPAR_MAC_CERT:-}" ]; then
  echo "::warning::No signing certificate: this build gets no lasting identity."
  exit 0
else
  printf %s "$SECPAR_MAC_CERT" | openssl base64 -d -A > "$work/certificate.p12"
fi
keychain="$HOME/Library/Keychains/secpar-signing.keychain-db"
pass=$(openssl rand -hex 16)
security delete-keychain "$keychain" 2>/dev/null || true
security create-keychain -p "$pass" "$keychain"
security set-keychain-settings -t 7200 "$keychain"
security unlock-keychain -p "$pass" "$keychain"
security import "$work/certificate.p12" -k "$keychain" -P "$SECPAR_MAC_CERT_PASSWORD" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$pass" "$keychain" > /dev/null
security list-keychains -d user -s "$keychain" $(security list-keychains -d user | tr -d '"')
identity=$(security find-identity -p codesigning "$keychain" | awk '/[0-9A-F]{40}/ {print $2; exit}')
test -n "$identity"
echo "Signing as $identity"
echo "SECPAR_MAC_IDENTITY=$identity" >> "$GITHUB_ENV"
