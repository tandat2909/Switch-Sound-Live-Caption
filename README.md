# Switch Sound — Live Caption

Ứng dụng Linux (Rust + Slint) để **chọn thiết bị phát âm thanh cho từng ứng dụng / từng luồng**
và **làm phụ đề trực tiếp chạy hoàn toàn trên máy** (nhận dạng giọng nói + dịch, không gửi dữ liệu đi đâu).

## Tính năng

- Chuyển từng luồng âm thanh sang Bluetooth, loa máy, tai nghe dây, USB, HDMI…; nhóm các luồng của
  cùng một ứng dụng, chỉnh chung hoặc riêng từng luồng.
- Phát một luồng ra **nhiều thiết bị đã chọn** cùng lúc (sink gộp).
- Ghim quy tắc theo ứng dụng; tự về loa máy khi Bluetooth ngắt, tự quay lại khi kết nối lại;
  nhận biết cắm / rút tai nghe.
- Icon khay hệ thống với popup chuyển nhanh.
- **Phụ đề trực tiếp** cho từng nguồn, mỗi nguồn một cửa sổ; **phụ đề nổi** trên màn hình (như Live Caption);
  sao chép và lưu `.txt` / `.srt` kèm thời gian.
- Nhận dạng: Zipformer streaming (sherpa-onnx, CPU) hoặc Whisper (whisper.cpp, CPU hoặc **GPU mọi hãng qua Vulkan**).
- Dịch: Opus-MT / M2M100 qua CTranslate2. Model tải về khi dùng lần đầu; có trang quản lý và thêm model riêng.
- Công cụ dòng lệnh `switch-sound` (list / move / default / volume / mute / port / watch).

## Yêu cầu

- Linux x86_64 dùng PipeWire (pipewire-pulse) hoặc PulseAudio.
- Đã thử trên Linux Mint 22.3 (Cinnamon); gói `.deb` cài được trên Ubuntu 22.04+, Linux Mint 21+, Debian 12+.
- macOS 14.2+ (Apple Silicon / Intel): build trên máy Mac, xem [Build trên macOS](#build-trên-macos).

## Build (trong Docker, máy không cần cài Rust)

```bash
./build.sh                 # cargo build --release trong container
./build.sh test            # chạy test
./build-deb.sh             # đóng gói dist/switch-sound_<version>_amd64.deb
```

## Cài

```bash
sudo apt install ./dist/switch-sound_*_amd64.deb
# hoặc cài cho riêng người dùng hiện tại (không cần sudo):
./install.sh --autostart
```

## Build trên macOS

Hỗ trợ **macOS 14.2 trở lên** (Apple Silicon và Mac Intel). Build trực tiếp trên máy Mac, không qua Docker.

1. Cài công cụ:

   ```bash
   xcode-select --install                 # Xcode Command Line Tools (clang, lipo, codesign...)
   curl https://sh.rustup.rs -sSf | sh    # Rust
   brew install cmake
   softwareupdate --install-rosetta --agree-to-license   # chỉ cần khi build bản universal trên Apple Silicon
   ```

2. Build:

   ```bash
   ./build-macos.sh                # universal (arm64 + x86_64) -> dist/Switch Sound.app + dist/SwitchSound-<version>-macos-universal.dmg
   ./build-macos.sh --arch arm64   # chỉ Apple Silicon, nhanh hơn
   ```

   Script build 4 binary (`switch-sound-gui`, `switch-sound`, `switch-sound-translate`, `switch-sound-whisper`),
   ghép `lipo`, tạo `.app` (Info.plist, icon, thông báo xin quyền tiếng Việt / tiếng Anh), ký ad-hoc và tạo `.dmg`.

3. Cài: mở file `.dmg`, kéo **Switch Sound** vào **Applications**.
   Lệnh dòng lệnh nằm trong gói: `/Applications/Switch Sound.app/Contents/MacOS/switch-sound`.

**Quyền cần cấp**

- **Ghi âm thanh hệ thống** (System Audio Recording): macOS hỏi ở lần đầu chuyển âm thanh của một ứng dụng
  hoặc bật phụ đề. Chưa cấp thì ứng dụng được chuyển sẽ im lặng. Bật lại ở
  *Cài đặt hệ thống → Quyền riêng tư & Bảo mật → Ghi màn hình & âm thanh hệ thống → Chỉ ghi âm thanh hệ thống*.
- App ký ad-hoc nên **mỗi lần build lại** macOS coi là app mới: phải cấp lại quyền
  (xoá mục cũ trong danh sách trên rồi mở app, hoặc `tccutil reset AudioCapture dev.switch-sound.SwitchSound`).

**Gatekeeper (app không ký bằng Apple Developer ID)**

- App tự build trên chính máy đó chạy bình thường.
- Mang file `.dmg` sang máy khác: macOS báo "không thể mở vì không xác minh được nhà phát triển".
  Cách mở: chuột phải vào app → **Mở** → **Mở**; hoặc chạy

  ```bash
  xattr -dr com.apple.quarantine "/Applications/Switch Sound.app"
  ```

**Khác với Linux**

- Chuyển ứng dụng sang thiết bị khác dùng Core Audio process tap: Switch Sound tắt tiếng bản gốc và tự phát lại ra
  thiết bị chọn (chậm hơn khoảng 10–30 ms). Chỉ có hiệu lực khi app Switch Sound đang chạy; thoát app thì
  các ứng dụng về thiết bị của chúng. Lệnh `switch-sound move` trên macOS giữ chạy tới khi Ctrl+C.
- Phát ra nhiều thiết bị: aggregate device có bù lệch đồng hồ, cả hai bản do Switch Sound phát nên khớp nhau.
- Không có: âm lượng riêng từng ứng dụng, đổi cổng / nhận biết cắm tai nghe, tên bài / ảnh bìa
  (macOS không có API công khai tương đương MPRIS).
- Whisper chạy GPU qua **Metal**; dịch (CTranslate2) dùng Apple Accelerate.

## Cấu trúc

| Thư mục | Nội dung |
|---|---|
| `crates/core` | Điều khiển âm thanh: PulseAudio (Linux), Core Audio + process tap (macOS); thiết bị, luồng, sink gộp, quy tắc, theo dõi sự kiện |
| `crates/cli` | Công cụ dòng lệnh `switch-sound` |
| `crates/app` | Giao diện Slint (`switch-sound-gui`), icon khay, phụ đề, trang Mô hình AI |
| `crates/caption` | Phụ đề: thu âm từng luồng, nhận dạng, phiên phụ đề, tải model, xuất file |
| `crates/translate` | Tiến trình dịch `switch-sound-translate` (CTranslate2) |
| `crates/whisper-engine` | Tiến trình nhận dạng `switch-sound-whisper` (whisper.cpp, Vulkan / Metal trên macOS) |
| `research/` | Mã đo hiệu năng, không thuộc app |

Dịch và Whisper chạy ở tiến trình riêng vì các thư viện C++ dựng sẵn (onnxruntime, ggml, sentencepiece)
không chạy chung một tiến trình được.

## Giấy phép

MIT (xem `LICENSE`). Font Be Vietnam Pro theo giấy phép OFL (`crates/app/ui/fonts/OFL.txt`).
Model AI có giấy phép riêng (Apache-2.0 / MIT), được tải về khi dùng.
