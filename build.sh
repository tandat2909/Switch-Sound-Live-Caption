#!/usr/bin/env bash
# Build trong Docker, xuất binary ra ./target trên máy host.
#   ./build.sh                 -> cargo build --release
#   ./build.sh test            -> cargo test
#   ./build.sh clippy ...      -> cargo clippy ...
set -euo pipefail
cd "$(dirname "$0")"

IMAGE=switch-sound-build
docker build -q -f docker/Dockerfile.build -t "$IMAGE" docker >/dev/null

[ $# -eq 0 ] && set -- build --release
mkdir -p .cache/cargo

docker run --rm \
  -u "$(id -u):$(id -g)" \
  -v "$PWD":/src -w /src \
  -e CARGO_HOME=/src/.cache/cargo \
  -e HOME=/tmp \
  "$IMAGE" cargo "$@"
