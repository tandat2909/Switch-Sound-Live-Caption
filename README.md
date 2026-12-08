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
- Đã thử trên Linux Mint 22.3 (Cinnamon).
- Bản build portable (`./build-portable.sh`, glibc 2.28) chạy trên Ubuntu 20.04+, Linux Mint 20+, Debian 10+,
  Fedora, RHEL / AlmaLinux / Rocky 8+, openSUSE Leap 15.x / Tumbleweed, Arch.
  Bản `./build-deb.sh` (Debian 12, glibc 2.36) chỉ chạy trên Ubuntu 22.04+, Linux Mint 21+, Debian 12+.
- Whisper chạy GPU cần driver Vulkan của máy (`mesa-vulkan-drivers` hoặc driver NVIDIA); không có thì chạy CPU.

## Build (trong Docker, máy không cần cài Rust)

```bash
./build.sh                 # cargo build --release trong container
./build.sh test            # chạy test
./build-deb.sh             # đóng gói dist/switch-sound_<version>_amd64.deb
```

### Bản chạy trên nhiều distro (glibc 2.28)

```bash
./build-portable.sh            # build trong AlmaLinux 8 (manylinux_2_28), kiểm tra glibc, đóng gói tất cả
./build-portable.sh build      # chỉ build + in phiên bản GLIBC / GLIBCXX cao nhất mỗi binary cần
./build-portable.sh package    # chỉ đóng gói lại từ lần build trước
```

Kết quả ở `dist/`:

| File | Dùng cho |
|---|---|
| `switch-sound-<version>-x86_64.AppImage` | mọi distro, không cần cài (Arch: dùng file này) |
| `switch-sound-<version>-1.x86_64.rpm` | Fedora, RHEL / AlmaLinux / Rocky 8+, openSUSE |
| `switch-sound_<version>-1_amd64.deb` | Ubuntu, Linux Mint, Debian |
| `switch-sound-<version>-linux-x86_64.tar.gz` | cài cho riêng người dùng bằng `install.sh` |

- Build ở `.cache/target-portable`, không đụng `./target`. Mặc định biên dịch 4 luồng (`JOBS=8 ./build-portable.sh` để đổi).
- Lần đầu mất thêm khoảng 15 phút để dựng image (build `glslc` từ mã nguồn vì AlmaLinux 8 không có sẵn).
- Gói không kèm thư viện âm thanh, đồ hoạ, Vulkan: dùng của máy (PulseAudio/PipeWire, Mesa, driver GPU).

## Cài

```bash
sudo apt install ./dist/switch-sound_*_amd64.deb         # Ubuntu, Mint, Debian
sudo dnf install ./dist/switch-sound-*.x86_64.rpm        # Fedora, RHEL / Alma / Rocky
sudo zypper install ./dist/switch-sound-*.x86_64.rpm     # openSUSE

# AppImage: không cần cài
chmod +x switch-sound-*-x86_64.AppImage
./switch-sound-*-x86_64.AppImage              # mở giao diện
./switch-sound-*-x86_64.AppImage cli list     # công cụ dòng lệnh
# Máy không có FUSE (fusermount): thêm --appimage-extract-and-run

# Cài cho riêng người dùng hiện tại (không cần sudo), trong thư mục mã nguồn đã build
# hoặc thư mục giải nén từ switch-sound-<version>-linux-x86_64.tar.gz:
./install.sh --autostart
```

## Cấu trúc

| Thư mục | Nội dung |
|---|---|
| `crates/core` | Điều khiển âm thanh qua giao thức PulseAudio: thiết bị, luồng, sink gộp, quy tắc, theo dõi sự kiện |
| `crates/cli` | Công cụ dòng lệnh `switch-sound` |
| `crates/app` | Giao diện Slint (`switch-sound-gui`), icon khay, phụ đề, trang Mô hình AI |
| `crates/caption` | Phụ đề: thu âm từng luồng, nhận dạng, phiên phụ đề, tải model, xuất file |
| `crates/translate` | Tiến trình dịch `switch-sound-translate` (CTranslate2) |
| `crates/whisper-engine` | Tiến trình nhận dạng `switch-sound-whisper` (whisper.cpp, Vulkan) |
| `research/` | Mã đo hiệu năng, không thuộc app |

Dịch và Whisper chạy ở tiến trình riêng vì các thư viện C++ dựng sẵn (onnxruntime, ggml, sentencepiece)
không chạy chung một tiến trình được.

## Giấy phép

MIT (xem `LICENSE`). Font Be Vietnam Pro theo giấy phép OFL (`crates/app/ui/fonts/OFL.txt`).
Model AI có giấy phép riêng (Apache-2.0 / MIT), được tải về khi dùng.
