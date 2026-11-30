#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

CARGO_FEATURES="${CARGO_FEATURES:-${1:-}}"
SIGN_PFX_PATH="${SIGN_PFX_PATH:-certs/codesign.pfx}"
SIGN_PASSWORD="${SIGN_PASSWORD:-}"

mkdir -p dist

SECRET_ARGS=()
TMP_PASS_FILE=""
cleanup() {
  if [ -n "$TMP_PASS_FILE" ] && [ -f "$TMP_PASS_FILE" ]; then
    rm -f "$TMP_PASS_FILE"
  fi
}
trap cleanup EXIT

if [ -s "$SIGN_PFX_PATH" ]; then
  TMP_PASS_FILE="$(mktemp)"
  chmod 600 "$TMP_PASS_FILE"
  printf '%s' "$SIGN_PASSWORD" > "$TMP_PASS_FILE"
  SECRET_ARGS+=(--secret "id=sign_pfx,src=${SIGN_PFX_PATH}")
  SECRET_ARGS+=(--secret "id=sign_pass,src=${TMP_PASS_FILE}")
  echo "Using Authenticode certificate: ${SIGN_PFX_PATH}"
else
  echo "Note: No ${SIGN_PFX_PATH} found; building unsigned executable."
fi

DOCKER_BUILDKIT=1 docker build \
  -f Dockerfile.windows \
  --target export \
  --build-arg "CARGO_FEATURES=${CARGO_FEATURES}" \
  "${SECRET_ARGS[@]}" \
  --output type=local,dest=./dist \
  .

echo ""
echo "Build artifacts in ./dist:"
ls -lh dist/
cat dist/SHA256SUMS.txt
