#!/usr/bin/env bash
# Chạy TRONG image switch-sound-portable (gọi từ ./build-portable.sh, không gọi tay).
#   package.sh check     in phiên bản GLIBC / GLIBCXX cao nhất mỗi binary cần, lỗi nếu vượt MAX_GLIBC
#   package.sh appimage  dist/switch-sound-<ver>-x86_64.AppImage
#   package.sh rpm       dist/switch-sound-<ver>-1.x86_64.rpm
#   package.sh tarball   dist/switch-sound-<ver>-linux-x86_64.tar.gz
# Biến: REL (thư mục chứa 4 binary), DIST (thư mục kết quả), MAX_GLIBC (mặc định 2.28).
set -euo pipefail
cd "$(dirname "$0")/../.."

REL=${REL:-${CARGO_TARGET_DIR:-target}/release}
DIST=${DIST:-dist}
MAX_GLIBC=${MAX_GLIBC:-2.28}
BINS=(switch-sound-gui switch-sound switch-sound-translate switch-sound-whisper)
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$DIST"

for b in "${BINS[@]}"; do
  [ -x "$REL/$b" ] || { echo "Thiếu $REL/$b, build trước đã" >&2; exit 1; }
done

# Cây thư mục chuẩn /usr, dùng chung cho AppImage và .rpm.
stage_usr() { # $1 = thư mục gốc
  local r=$1
  for b in "${BINS[@]}"; do install -Dm755 "$REL/$b" "$r/usr/bin/$b"; done
  install -Dm644 packaging/switch-sound.desktop "$r/usr/share/applications/switch-sound.desktop"
  install -Dm644 crates/app/ui/icons/logo-256.png "$r/usr/share/icons/hicolor/256x256/apps/switch-sound.png"
  install -Dm644 crates/app/ui/icons/logo-128.png "$r/usr/share/icons/hicolor/128x128/apps/switch-sound.png"
  install -Dm644 LICENSE "$r/usr/share/licenses/switch-sound/LICENSE"
  install -Dm644 crates/app/ui/fonts/OFL.txt "$r/usr/share/licenses/switch-sound/OFL-BeVietnamPro.txt"
}

max_ver() { # $1 = file, $2 = tiền tố (GLIBC_ / GLIBCXX_)
  { objdump -T "$1" | grep -o "$2[0-9][0-9.]*" || true; } | sed "s/^$2//" | sort -uV | tail -1
}

cmd_check() {
  local bad=0 g x
  printf '%-24s %-10s %s\n' binary GLIBC GLIBCXX
  for b in "${BINS[@]}"; do
    g=$(max_ver "$REL/$b" GLIBC_); x=$(max_ver "$REL/$b" GLIBCXX_)
    printf '%-24s %-10s %s\n' "$b" "${g:--}" "${x:--}"
    if [ -n "$g" ] && [ "$(printf '%s\n%s\n' "$g" "$MAX_GLIBC" | sort -V | tail -1)" != "$MAX_GLIBC" ]; then
      echo "  !! $b cần GLIBC_$g, vượt mức $MAX_GLIBC" >&2; bad=1
    fi
  done
  echo "Thư viện hệ thống cần (NEEDED):"
  local libs l
  for b in "${BINS[@]}"; do
    libs=$(objdump -p "$REL/$b" | awk '/NEEDED/{print $2}')
    echo "  $b: $(echo $libs)"
    # Chỉ cho phép soname giống nhau trên mọi distro (vd. libbz2 khác soname giữa Fedora và Debian).
    for l in $libs; do
      case "$l" in
        libc.so.6|libm.so.6|libpthread.so.0|libdl.so.2|librt.so.1|ld-linux-x86-64.so.2|libgcc_s.so.1|\
        libstdc++.so.6|libpulse.so.0|libfontconfig.so.1|libvulkan.so.1|libdbus-1.so.3) ;;
        *) echo "  !! $b cần $l: chưa chắc có cùng soname trên các distro, nên link tĩnh" >&2; bad=1 ;;
      esac
    done
  done
  return $bad
}

cmd_appimage() {
  local app=$WORK/AppDir out="$DIST/switch-sound-$VERSION-x86_64.AppImage"
  stage_usr "$app"
  install -Dm755 packaging/linux/AppRun "$app/AppRun"
  cp packaging/switch-sound.desktop "$app/switch-sound.desktop"
  cp crates/app/ui/icons/logo-256.png "$app/switch-sound.png"
  ln -s switch-sound.png "$app/.DirIcon"
  # Không đóng kèm libvulkan / GL / X11 / pulse / fontconfig: lấy của máy người dùng
  # (driver GPU, âm thanh phải khớp hệ thống). Binary chỉ cần glibc >= 2.28.
  rm -f "$out"
  ARCH=x86_64 appimagetool --no-appstream --runtime-file /opt/appimage-runtime-x86_64 "$app" "$out"
  ls -l "$out"
}

cmd_rpm() {
  local root=$WORK/rpmroot top=$WORK/rpmbuild
  stage_usr "$root"
  install -Dm644 packaging/switch-sound-autostart.desktop "$root/etc/xdg/autostart/switch-sound.desktop"
  rpmbuild -bb --quiet \
    --define "_topdir $top" --define "_version $VERSION" --define "stage $root" \
    packaging/linux/switch-sound.spec
  cp "$top"/RPMS/x86_64/*.rpm "$DIST/"
  ls -l "$DIST"/switch-sound-"$VERSION"-*.rpm
}

cmd_tarball() {
  local name="switch-sound-$VERSION-linux-x86_64" d
  d=$WORK/$name
  for b in "${BINS[@]}"; do install -Dm755 "$REL/$b" "$d/bin/$b"; done
  install -Dm755 install.sh "$d/install.sh"
  install -Dm644 packaging/switch-sound.desktop "$d/share/switch-sound.desktop"
  install -Dm644 crates/app/ui/icons/logo-256.png "$d/share/switch-sound.png"
  install -Dm644 LICENSE "$d/LICENSE"
  install -Dm644 crates/app/ui/fonts/OFL.txt "$d/OFL-BeVietnamPro.txt"
  install -Dm644 README.md "$d/README.md"
  tar -C "$WORK" --owner=0 --group=0 -czf "$DIST/$name.tar.gz" "$name"
  ls -l "$DIST/$name.tar.gz"
}

[ $# -gt 0 ] || set -- check appimage rpm tarball
for c in "$@"; do "cmd_$c"; done
