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
