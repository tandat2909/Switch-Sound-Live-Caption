#!/usr/bin/env bash
# Cài Switch Sound cho người dùng hiện tại (không cần sudo, không cần Docker).
# Chạy được trong thư mục mã nguồn (sau ./build.sh) hoặc trong thư mục giải nén từ
# switch-sound-<version>-linux-x86_64.tar.gz.
#   ./install.sh              cài CLI + app giao diện + lối tắt trong menu
#   ./install.sh --autostart  cài thêm: tự chạy (ẩn xuống khay) khi đăng nhập
#   ./install.sh --uninstall  gỡ
set -euo pipefail
cd "$(dirname "$0")"

BIN="$HOME/.local/bin"
APPS="$HOME/.local/share/applications"
ICON="$HOME/.local/share/icons/hicolor/256x256/apps/switch-sound.png"
AUTO="$HOME/.config/autostart/switch-sound.desktop"

if [ "${1:-}" = "--uninstall" ]; then
  rm -f "$BIN/switch-sound" "$BIN/switch-sound-gui" "$BIN/switch-sound-translate" "$BIN/switch-sound-whisper" \
        "$APPS/switch-sound.desktop" "$ICON" "$AUTO"
  echo "Đã gỡ Switch Sound (cấu hình ở ~/.config/switch-sound được giữ lại)."
  exit 0
fi

if [ -x bin/switch-sound-gui ]; then   # bản tarball
  SRC=bin; ICON_SRC=share/switch-sound.png; DESKTOP_SRC=share/switch-sound.desktop
else                                  # thư mục mã nguồn
  SRC=target/release; ICON_SRC=crates/app/ui/icons/logo-256.png; DESKTOP_SRC=packaging/switch-sound.desktop
fi
# Hai tiến trình phụ đề (dịch, Whisper) phải nằm cạnh switch-sound-gui.
for b in switch-sound switch-sound-gui switch-sound-translate switch-sound-whisper; do
  [ -x "$SRC/$b" ] || { echo "Chưa có $SRC/$b, chạy ./build.sh trước"; exit 1; }
  install -Dm755 "$SRC/$b" "$BIN/$b"
done
install -Dm644 "$ICON_SRC"    "$ICON"
install -Dm644 "$DESKTOP_SRC" "$APPS/switch-sound.desktop"
sed -i "s|^Exec=.*|Exec=$BIN/switch-sound-gui|" "$APPS/switch-sound.desktop"
gtk-update-icon-cache -q "$HOME/.local/share/icons/hicolor" 2>/dev/null || true

if [ "${1:-}" = "--autostart" ]; then
  install -Dm644 "$APPS/switch-sound.desktop" "$AUTO"
  sed -i "s|^Exec=.*|Exec=$BIN/switch-sound-gui --hidden|" "$AUTO"
  echo "Đã bật tự khởi động (ẩn xuống khay khi đăng nhập)."
fi

echo "Đã cài: $BIN/switch-sound, $BIN/switch-sound-gui"
echo "Mở từ menu ứng dụng: Switch Sound"
