#!/usr/bin/env bash
# A/B scroll benchmark over CSS feature flags (Xvfb, software rendering).
# FLAGSETS="none;no-sheen;no-noise" scripts/gui-flags-bench.sh
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
docker run --rm -i --user "$(id -u):$(id -g)" -e HOME=/tmp/home -e SLENS_DATA_DIR=/work/target/bench-data \
  -e FLAGSETS="${FLAGSETS:-none}" -v "$ROOT:/work" -w /work spacelens-build:2 bash /work/scripts/gui-flags-bench-inner.sh
