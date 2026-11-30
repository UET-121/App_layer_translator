#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

CARGO_FEATURES="${CARGO_FEATURES:-${1:-}}"

mkdir -p dist

DOCKER_BUILDKIT=1 docker build \
  -f Dockerfile.windows \
  --target export \
  --build-arg "CARGO_FEATURES=${CARGO_FEATURES}" \
  --output type=local,dest=./dist \
  .

echo ""
echo "Build artifacts in ./dist:"
ls -lh dist/
cat dist/SHA256SUMS.txt
