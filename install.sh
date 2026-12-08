#!/usr/bin/env bash
# Cài Switch Sound cho người dùng hiện tại (không cần sudo, không cần Docker).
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
  rm -f "$BIN/switch-sound" "$BIN/switch-sound-gui" "$APPS/switch-sound.desktop" "$ICON" "$AUTO"
  echo "Đã gỡ Switch Sound (cấu hình ở ~/.config/switch-sound được giữ lại)."
  exit 0
fi

for b in switch-sound switch-sound-gui; do
  [ -x "target/release/$b" ] || { echo "Chưa có target/release/$b, chạy ./build.sh trước"; exit 1; }
done

install -Dm755 target/release/switch-sound     "$BIN/switch-sound"
install -Dm755 target/release/switch-sound-gui "$BIN/switch-sound-gui"
install -Dm644 crates/app/ui/icons/logo-256.png "$ICON"
install -Dm644 packaging/switch-sound.desktop   "$APPS/switch-sound.desktop"
sed -i "s|^Exec=.*|Exec=$BIN/switch-sound-gui|" "$APPS/switch-sound.desktop"
gtk-update-icon-cache -q "$HOME/.local/share/icons/hicolor" 2>/dev/null || true

if [ "${1:-}" = "--autostart" ]; then
  install -Dm644 "$APPS/switch-sound.desktop" "$AUTO"
  sed -i "s|^Exec=.*|Exec=$BIN/switch-sound-gui --hidden|" "$AUTO"
  echo "Đã bật tự khởi động (ẩn xuống khay khi đăng nhập)."
fi

echo "Đã cài: $BIN/switch-sound, $BIN/switch-sound-gui"
echo "Mở từ menu ứng dụng: Switch Sound"
