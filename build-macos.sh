#!/usr/bin/env bash
# Build Switch Sound cho macOS 14.2+ (chạy trên máy Mac, không dùng Docker).
#
#   ./build-macos.sh                 # universal (arm64 + x86_64) -> dist/Switch Sound.app + .dmg
#   ./build-macos.sh --arch arm64    # chỉ Apple Silicon (nhanh hơn, không cần Rosetta)
#   ./build-macos.sh --arch x86_64   # chỉ Mac Intel
#   ./build-macos.sh --no-dmg        # chỉ tạo .app
#
# Cần: Xcode Command Line Tools (xcode-select --install), rustup, cmake (brew install cmake).
# Không cần Vulkan: Whisper chạy GPU qua Metal.
# App được ký ad-hoc (codesign -s -), không notarize: xem README mục "Build trên macOS".
set -euo pipefail
cd "$(dirname "$0")"

ARCH=universal
DMG=1
while [ $# -gt 0 ]; do
  case "$1" in
    --arch) ARCH="${2:?thiếu giá trị cho --arch}"; shift 2 ;;
    --no-dmg) DMG=0; shift ;;
    -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
    *) echo "Tham số không hợp lệ: $1" >&2; exit 2 ;;
  esac
done

APP_NAME="Switch Sound"
BUNDLE_ID="dev.switch-sound.SwitchSound"
MIN_MACOS="14.2"
BINS=(switch-sound-gui switch-sound switch-sound-translate switch-sound-whisper)
PKGS=(-p switch-sound-app -p switch-sound-cli -p switch-sound-translate -p switch-sound-whisper)
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

die() { echo "LỖI: $*" >&2; exit 1; }
step() { printf '\n==> %s\n' "$*"; }

# ---------------------------------------------------------------- kiểm tra
step "Kiểm tra công cụ"
[ "$(uname -s)" = Darwin ] || die "script này chạy trên macOS"
xcode-select -p >/dev/null 2>&1 || die "chưa có Xcode Command Line Tools: chạy 'xcode-select --install'"
command -v rustup >/dev/null || die "chưa có rustup: xem https://rustup.rs"
command -v cmake >/dev/null || die "chưa có cmake: 'brew install cmake'"
for t in lipo codesign hdiutil sips iconutil plutil; do
  command -v "$t" >/dev/null || die "thiếu lệnh $t (thuộc Xcode Command Line Tools / macOS)"
done
OS_VER=$(sw_vers -productVersion)
if [ "$(printf '%s\n%s\n' "$MIN_MACOS" "$OS_VER" | sort -V | head -1)" != "$MIN_MACOS" ]; then
  echo "Cảnh báo: máy đang chạy macOS $OS_VER; app cần macOS $MIN_MACOS+ để chạy (build vẫn được)."
fi

HOST_ARCH=$(uname -m) # arm64 | x86_64
case "$ARCH" in
  universal) TARGETS=(aarch64-apple-darwin x86_64-apple-darwin) ;;
  arm64|aarch64) TARGETS=(aarch64-apple-darwin) ;;
  x86_64) TARGETS=(x86_64-apple-darwin) ;;
  *) die "--arch phải là universal | arm64 | x86_64" ;;
esac
rustup target add "${TARGETS[@]}" >/dev/null

export MACOSX_DEPLOYMENT_TARGET="$MIN_MACOS"
export CMAKE_PARALLEL="${CMAKE_PARALLEL:-$(sysctl -n hw.ncpu)}"

# ---------------------------------------------------------------- build
# ct2rs-sys (CTranslate2) đọc kiến trúc bằng cfg!() trong build script, tức kiến trúc của MÁY
# BUILD, nên trên Apple Silicon nó luôn dựng CTranslate2 arm64. Bản x86_64 vì thế phải build bằng
# toolchain Rust x86_64 (chạy qua Rosetta 2) để build script cũng là x86_64.
build_target() {
  local target=$1
  step "Build $target"
  if [ "$target" = x86_64-apple-darwin ] && [ "$HOST_ARCH" = arm64 ]; then
    arch -x86_64 /usr/bin/true 2>/dev/null \
      || die "cần Rosetta 2 để build bản x86_64: 'softwareupdate --install-rosetta --agree-to-license' (hoặc dùng --arch arm64)"
    local tc=stable-x86_64-apple-darwin
    rustup toolchain list | grep -q "^$tc" || rustup toolchain install "$tc" --profile minimal --force-non-host
    rustup target add --toolchain "$tc" x86_64-apple-darwin >/dev/null
    rustup run "$tc" cargo build --release --target "$target" "${PKGS[@]}"
  else
    cargo build --release --target "$target" "${PKGS[@]}"
  fi
}
for t in "${TARGETS[@]}"; do build_target "$t"; done

# ---------------------------------------------------------------- ghép universal
OUT=dist/macos-bin
rm -rf "$OUT" && mkdir -p "$OUT"
for b in "${BINS[@]}"; do
  inputs=()
  for t in "${TARGETS[@]}"; do inputs+=("target/$t/release/$b"); done
  if [ ${#inputs[@]} -gt 1 ]; then
    lipo -create -output "$OUT/$b" "${inputs[@]}"
  else
    cp "${inputs[0]}" "$OUT/$b"
  fi
  lipo -info "$OUT/$b"
done

# ---------------------------------------------------------------- .app
step "Tạo $APP_NAME.app"
APP="dist/$APP_NAME.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/vi.lproj" "$APP/Contents/Resources/en.lproj"
# Bốn binary nằm cạnh nhau: app tìm tiến trình phụ (dịch, Whisper) cạnh file chạy của nó.
for b in "${BINS[@]}"; do install -m 755 "$OUT/$b" "$APP/Contents/MacOS/$b"; done

# Icon .icns từ logo PNG
ICONSET=$(mktemp -d)/AppIcon.iconset
mkdir -p "$ICONSET"
SRC=crates/app/ui/icons/logo-256.png
for s in 16 32 128 256; do
  sips -z $s $s "$SRC" --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2))
  sips -z $d $d "$SRC" --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/AppIcon.icns"
rm -rf "$(dirname "$ICONSET")"

CAPTURE_VI="Switch Sound cần quyền ghi âm thanh hệ thống để chuyển âm thanh của từng ứng dụng sang thiết bị phát khác và để làm phụ đề trực tiếp. Âm thanh chỉ được xử lý trên máy này."
CAPTURE_EN="Switch Sound needs system audio recording access to route each app's audio to another output device and to create live captions. Audio is processed only on this Mac."
MIC_VI="Switch Sound không thu micro. macOS có thể hỏi quyền này khi thiết bị phát (tai nghe Bluetooth / USB) có kèm micro."
MIC_EN="Switch Sound does not record the microphone. macOS may ask for this when an output device (Bluetooth / USB headset) also has a microphone."

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>vi</string>
  <key>CFBundleLocalizations</key><array><string>vi</string><string>en</string></array>
  <key>CFBundleExecutable</key><string>switch-sound-gui</string>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleName</key><string>$APP_NAME</string>
  <key>CFBundleDisplayName</key><string>$APP_NAME</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>$MIN_MACOS</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
  <key>LSUIElement</key><false/>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSAudioCaptureUsageDescription</key><string>$CAPTURE_VI</string>
  <key>NSMicrophoneUsageDescription</key><string>$MIC_VI</string>
</dict>
</plist>
EOF
plutil -lint "$APP/Contents/Info.plist" >/dev/null

# Thông báo xin quyền theo ngôn ngữ hệ thống
strings_file() { # $1 = thư mục .lproj, $2 = câu ghi âm hệ thống, $3 = câu micro
  printf '"NSAudioCaptureUsageDescription" = "%s";\n"NSMicrophoneUsageDescription" = "%s";\n' "$2" "$3" \
    > "$APP/Contents/Resources/$1/InfoPlist.strings"
  plutil -lint "$APP/Contents/Resources/$1/InfoPlist.strings" >/dev/null
}
strings_file vi.lproj "$CAPTURE_VI" "$MIC_VI"
strings_file en.lproj "$CAPTURE_EN" "$MIC_EN"
printf 'APPL????' > "$APP/Contents/PkgInfo"

# ---------------------------------------------------------------- ký ad-hoc
step "Ký ad-hoc"
# Ký từng binary phụ trước rồi ký cả gói (--deep để chắc chắn mọi file trong Contents/MacOS được ký).
for b in switch-sound switch-sound-translate switch-sound-whisper; do
  codesign --force -s - "$APP/Contents/MacOS/$b"
done
codesign --force --deep -s - "$APP"
codesign --verify --deep --strict "$APP"
echo "Đã ký: $APP"

# ---------------------------------------------------------------- .dmg
if [ "$DMG" = 1 ]; then
  step "Tạo .dmg"
  SUFFIX=$([ ${#TARGETS[@]} -gt 1 ] && echo universal || echo "${TARGETS[0]%%-*}")
  DMG_PATH="dist/SwitchSound-$VERSION-macos-$SUFFIX.dmg"
  STAGE=$(mktemp -d)
  cp -R "$APP" "$STAGE/"
  ln -s /Applications "$STAGE/Applications"
  rm -f "$DMG_PATH"
  hdiutil create -volname "$APP_NAME" -srcfolder "$STAGE" -ov -format UDZO "$DMG_PATH" >/dev/null
  rm -rf "$STAGE"
  echo "Đã tạo: $DMG_PATH"
fi

cat <<EOF

Xong. Cài: kéo "$APP_NAME.app" vào /Applications (hoặc mở file .dmg).
Lệnh dòng lệnh: "/Applications/$APP_NAME.app/Contents/MacOS/switch-sound"
Lần đầu chuyển âm thanh / bật phụ đề, macOS hỏi quyền "Ghi âm thanh hệ thống".
EOF
