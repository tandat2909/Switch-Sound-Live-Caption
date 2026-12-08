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

# Mặc định: bộ đệm cargo ở ./.cache/cargo, kết quả build ở ./target (như trước).
# Nhiều worktree có thể dùng chung bộ đệm / thư mục build (đỡ tải và build lại):
#   SWITCH_SOUND_CARGO_HOME=/đường/dẫn  SWITCH_SOUND_TARGET_DIR=/đường/dẫn  ./build.sh test
mkdir -p .cache/cargo
EXTRA=(-e CARGO_HOME=/src/.cache/cargo)
if [ -n "${SWITCH_SOUND_CARGO_HOME:-}" ]; then
  mkdir -p "$SWITCH_SOUND_CARGO_HOME"
  EXTRA=(-v "$SWITCH_SOUND_CARGO_HOME":/cargo -e CARGO_HOME=/cargo)
fi
if [ -n "${SWITCH_SOUND_TARGET_DIR:-}" ]; then
  mkdir -p "$SWITCH_SOUND_TARGET_DIR"
  EXTRA+=(-v "$SWITCH_SOUND_TARGET_DIR":/target -e CARGO_TARGET_DIR=/target)
fi

docker run --rm \
  -u "$(id -u):$(id -g)" \
  -v "$PWD":/src -w /src \
  "${EXTRA[@]}" \
  -e HOME=/tmp \
  "$IMAGE" cargo "$@"
