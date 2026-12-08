#!/usr/bin/env bash
# Build bản Linux chạy trên nhiều distro (glibc 2.28: Ubuntu 20.04+, Debian 10+, RHEL/Alma 8+,
# Fedora, openSUSE, Arch...) trong Docker rồi đóng gói vào ./dist.
#   ./build-portable.sh            build + kiểm tra glibc + đóng gói tất cả
#   ./build-portable.sh build      chỉ build + kiểm tra glibc
#   ./build-portable.sh package    chỉ đóng gói từ lần build trước (AppImage, .rpm, .deb, .tar.gz)
#   ./build-portable.sh check      chỉ in phiên bản glibc các binary cần
# Kết quả build ở .cache/target-portable, không đụng ./target của ./build.sh.
# Tuỳ chỉnh: SWITCH_SOUND_CARGO_HOME (bộ đệm cargo, mặc định ./.cache/cargo),
#   SWITCH_SOUND_PORTABLE_TARGET (thư mục build), JOBS (số luồng biên dịch, mặc định 4),
#   MAX_GLIBC (mặc định 2.28).
set -euo pipefail
cd "$(dirname "$0")"

IMAGE=switch-sound-portable
CARGO_CACHE=${SWITCH_SOUND_CARGO_HOME:-$PWD/.cache/cargo}
TARGET=${SWITCH_SOUND_PORTABLE_TARGET:-$PWD/.cache/target-portable}
JOBS=${JOBS:-4}
MAX_GLIBC=${MAX_GLIBC:-2.28}
STEP=${1:-all}
mkdir -p "$CARGO_CACHE" "$TARGET" dist

echo ">> Chuẩn bị image $IMAGE (lần đầu mất khoảng 15 phút: build glslc)"
docker build -q -f docker/Dockerfile.portable -t "$IMAGE" docker >/dev/null

run() {
  docker run --rm -u "$(id -u):$(id -g)" \
    -v "$PWD":/work/switch-sound -w /work/switch-sound \
    -v "$CARGO_CACHE":/cargo -e CARGO_HOME=/cargo \
    -v "$TARGET":/target -e CARGO_TARGET_DIR=/target \
    -e HOME=/tmp -e CARGO_BUILD_JOBS="$JOBS" -e CMAKE_BUILD_PARALLEL_LEVEL="$JOBS" \
    -e MAX_GLIBC="$MAX_GLIBC" -e DIST=dist \
    "$IMAGE" "$@"
}

if [ "$STEP" = all ] || [ "$STEP" = build ]; then
  echo ">> cargo build --release -j $JOBS"
  run cargo build --release --locked -j "$JOBS"
fi

if [ "$STEP" = all ] || [ "$STEP" = build ] || [ "$STEP" = check ]; then
  echo ">> Kiểm tra glibc (tối đa $MAX_GLIBC)"
  run packaging/linux/package.sh check
fi

if [ "$STEP" = all ] || [ "$STEP" = package ]; then
  echo ">> AppImage, .rpm, .tar.gz"
  run packaging/linux/package.sh appimage rpm tarball
  echo ">> .deb (cargo-deb trong image build Debian, dùng binary portable ở trên)"
  SWITCH_SOUND_CARGO_HOME="$CARGO_CACHE" SWITCH_SOUND_TARGET_DIR="$TARGET" \
    ./build.sh deb -p switch-sound-app --variant portable --no-build --output dist/
  ls -lh dist/
fi
