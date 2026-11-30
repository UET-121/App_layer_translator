#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

PUBLISHER_CN="${1:-Le Thien Duc}"
PFX_PASSWORD="${SIGN_PASSWORD:-}"
OUT_DIR="${CERT_OUT_DIR:-certs}"

if ! command -v openssl >/dev/null 2>&1; then
  echo "ERROR: openssl is required." >&2
  exit 1
fi

mkdir -p "$OUT_DIR"
chmod 700 "$OUT_DIR"

TMP_CONF="$(mktemp)"
cleanup() {
  rm -f "$TMP_CONF" "${OUT_DIR}/codesign.key" "${OUT_DIR}/publisher.pem"
}
trap cleanup EXIT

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
  -keyout "${OUT_DIR}/codesign.key" \
  -out "${OUT_DIR}/publisher.pem"

openssl x509 -in "${OUT_DIR}/publisher.pem" -outform DER -out "${OUT_DIR}/publisher.cer"

openssl pkcs12 -export \
  -inkey "${OUT_DIR}/codesign.key" \
  -in "${OUT_DIR}/publisher.pem" \
  -name "$PUBLISHER_CN" \
  -out "${OUT_DIR}/codesign.pfx" \
  -passout "pass:${PFX_PASSWORD}"

chmod 600 "${OUT_DIR}/codesign.pfx"
base64 -w 0 "${OUT_DIR}/codesign.pfx" > "${OUT_DIR}/codesign.pfx.b64.txt"
chmod 600 "${OUT_DIR}/codesign.pfx.b64.txt"

echo "Created:"
echo "  - ${OUT_DIR}/codesign.pfx         (private signing certificate - keep secret!)"
echo "  - ${OUT_DIR}/publisher.cer        (public certificate - import via scripts/trust-publisher.ps1)"
echo "  - ${OUT_DIR}/codesign.pfx.b64.txt (base64 for GitHub Secret WINDOWS_SIGN_PFX_B64)"
