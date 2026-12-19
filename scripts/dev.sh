#!/usr/bin/env bash
# Run a command inside the SpaceLens build container (Ubuntu 24.04 + Rust +
# Node + webkit2gtk-4.1 dev headers + lintian). The host needs only Docker.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
IMAGE="${SLENS_BUILD_IMAGE:-spacelens-build:2}"
if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
  docker build -t "$IMAGE" -f "$ROOT/packaging/docker/Dockerfile.build" "$ROOT/packaging/docker"
fi
mkdir -p "$ROOT/.cache/cargo" "$ROOT/.cache/home"
TTY=()
if [ -t 0 ] && [ -t 1 ]; then TTY=(-t); fi
exec docker run --rm -i "${TTY[@]}" \
  --user "$(id -u):$(id -g)" \
  -e HOME=/work/.cache/home \
  -e CARGO_HOME=/work/.cache/cargo \
  -e CARGO_TARGET_DIR=/work/target \
  -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}" \
  -e CARGO_TERM_COLOR=never \
  -v "$ROOT:/work" -w /work "$IMAGE" "$@"
