#!/usr/bin/env bash
# Build và đóng gói .deb trong Docker. Kết quả: dist/switch-sound_<version>_amd64.deb
set -euo pipefail
cd "$(dirname "$0")"
./build.sh build --release
./build.sh deb -p switch-sound-app --no-build --output dist/
ls -lh dist/*.deb
