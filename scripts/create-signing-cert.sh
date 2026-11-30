#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

PUBLISHER_CN="${1:-Le Thien Duc}"
PFX_PASSWORD="${SIGN_PASSWORD:-}"

if ! command -v openssl >/dev/null 2>&1; then
  echo "ERROR: openssl is required." >&2
  exit 1
fi

mkdir -p certs
chmod 700 certs

TMP_CONF="$(mktemp)"
trap 'rm -f "$TMP_CONF"' EXIT

cat > "$TMP_CONF" <<EOF
[req]
default_bits       = 4096
distinguished_name = req_distinguished_name
x509_extensions    = v3_codesign
prompt             = no

[req_distinguished_name]
CN = ${PUBLISHER_CN}
O  = App Layer Translator

[v3_codesign]
basicConstraints       = critical,CA:FALSE
keyUsage               = critical,digitalSignature
extendedKeyUsage       = codeSigning
subjectKeyIdentifier   = hash
authorityKeyIdentifier = keyid,issuer
EOF

openssl req -x509 -newkey rsa:4096 -sha256 -days 1825 -nodes \
  -config "$TMP_CONF" \
  -keyout certs/codesign.key \
  -out certs/publisher.pem

openssl x509 -in certs/publisher.pem -outform DER -out certs/publisher.cer
rm -f certs/publisher.pem

openssl pkcs12 -export \
  -inkey certs/codesign.key \
  -in certs/publisher.cer \
  -inform DER \
  -name "$PUBLISHER_CN" \
  -out certs/codesign.pfx \
  -passout "pass:${PFX_PASSWORD}"

chmod 600 certs/codesign.key certs/codesign.pfx
rm -f certs/codesign.key

echo "Created:"
echo "  - certs/codesign.pfx   (private signing certificate - keep secret!)"
echo "  - certs/publisher.cer  (public certificate - import via scripts/trust-publisher.ps1)"
echo ""
echo "To configure GitHub Actions signing secrets:"
echo "  1) WINDOWS_SIGN_PFX_B64:"
echo "     base64 -w 0 certs/codesign.pfx"
echo "  2) WINDOWS_SIGN_PFX_PASSWORD: (the password you used, or empty if none)"
