<div align="center">

<img src="crates/app/ui/icons/logo-256.png" alt="Switch Sound" width="128" height="128">

# Switch Sound — Live Caption

**Chọn thiết bị phát cho từng ứng dụng · Phụ đề trực tiếp chạy ngay trên máy**

Đưa Chrome ra loa Bluetooth, Zoom vào tai nghe, nhạc ra cả hai cùng lúc,
và bật phụ đề (kèm bản dịch) cho bất kỳ nguồn âm thanh nào mà không gửi dữ liệu đi đâu.

[![Release](https://img.shields.io/github/v/release/tandat2909/Switch-Sound-Live-Caption?include_prereleases&label=phi%C3%AAn%20b%E1%BA%A3n&color=008CFF)](https://github.com/tandat2909/Switch-Sound-Live-Caption/releases)
[![Linux](https://img.shields.io/badge/Linux-PipeWire%20%7C%20PulseAudio-22E6FF?logo=linux&logoColor=white)](#linux)
[![Windows](https://img.shields.io/badge/Windows-10%202004%2B%20%7C%2011-008CFF?logo=windows&logoColor=white)](#windows)
[![macOS](https://img.shields.io/badge/macOS-14.2%2B-8B3DFF?logo=apple&logoColor=white)](#macos)
[![Rust](https://img.shields.io/badge/Rust-Slint%20UI-D93CFF?logo=rust&logoColor=white)](https://slint.dev)
[![License: MIT](https://img.shields.io/badge/gi%E1%BA%A5y%20ph%C3%A9p-MIT-4c1)](LICENSE)

[Tính năng](#tính-năng) · [Giao diện](#giao-diện) · [Cài đặt](#cài-đặt) · [Build](#build-từ-mã-nguồn) · [Cấu trúc](#cấu-trúc-mã-nguồn)

</div>

<p align="center">
  <img src="docs/images/ung-dung.png" alt="Màn hình chính: mỗi ứng dụng chọn thiết bị phát riêng" width="880">
</p>

## Tính năng

### Âm thanh

| Tính năng | Mô tả | Linux | Windows | macOS |
|---|---|:-:|:-:|:-:|
| Thiết bị riêng cho từng ứng dụng | Chuyển từng luồng sang Bluetooth, loa máy, tai nghe dây, USB, HDMI…; nhóm các luồng của cùng ứng dụng, chỉnh chung hoặc riêng | ✅ | ✅ | ✅ |
| Phát ra nhiều thiết bị | Một luồng phát ra đúng các thiết bị đã chọn cùng lúc | ✅ | 🧪 | ✅ |
| Âm lượng / tắt tiếng từng ứng dụng | Tới 150% (Windows tối đa 100%) | ✅ | ✅ | ✅ |
| Ghim quy tắc | Ứng dụng đã ghim luôn phát ra thiết bị đã chọn | ✅ | ✅ | ✅ |
| Tự chuyển khi Bluetooth ngắt | Về loa máy, tự quay lại khi kết nối lại | ✅ | ✅ | ✅ |
| Cắm / rút tai nghe, đổi cổng | Nhận biết jack và đổi cổng của thiết bị | ✅ | — | — |
| Tên bài, ảnh bìa | Hiện bài đang phát, nhớ thiết bị theo từng tab | ✅ MPRIS | ✅ SMTC | — |
| Thiết bị mặc định & âm lượng thiết bị | Đặt thiết bị mặc định, chỉnh âm lượng từng thiết bị | ✅ | ✅ | ✅ |

### Phụ đề & AI

| Tính năng | Mô tả |
|---|---|
| Phụ đề trực tiếp | Mỗi nguồn âm thanh một cửa sổ phụ đề; **phụ đề nổi** trên màn hình như Live Caption |
| Nhận dạng giọng nói trên máy | Zipformer streaming (sherpa-onnx, CPU) hoặc Whisper (whisper.cpp, CPU hoặc **GPU mọi hãng qua Vulkan / Metal**) |
| Dịch trên máy | Opus-MT / M2M100 qua CTranslate2; model tải về khi dùng lần đầu, có trang quản lý và thêm model riêng |
| Lưu & xuất | Sao chép, lưu `.txt` / `.srt` kèm thời gian |
| Lịch sử phụ đề | Mỗi lần bật phụ đề là một phiên, lưu SQLite trên máy; xem dạng hội thoại, tìm kiếm, xuất `.md` |
| AI API *(tuỳ chọn)* | OpenAI, Claude, Gemini, OpenRouter, Groq, DeepSeek, Mistral, Ollama, LM Studio… để dịch bằng LLM |
| Tóm tắt bằng AI | Trò chuyện với phụ đề: việc cần làm, các bước, ý chính, email hoặc yêu cầu riêng; sửa Markdown, tìm theo chữ / khung giờ |
| Nhận dạng qua API | Theo câu (`/audio/transcriptions`: OpenAI, Groq) hoặc **realtime qua WebSocket** (OpenAI Realtime) |

> Nhận dạng và dịch mặc định chạy **hoàn toàn trên máy**. Chỉ khi bạn tự kết nối AI API thì nội dung phụ đề mới được gửi tới nhà cung cấp đã chọn.

### Tiện ích

| Tính năng | Mô tả |
|---|---|
| Icon khay hệ thống | Popup chuyển nhanh thiết bị ngay trên khay / thanh menu |
| Khởi động cùng hệ thống | Bật / tắt trong Cài đặt, tự chạy ẩn xuống khay khi đăng nhập |
| Hai ngôn ngữ | Tiếng Việt và tiếng Anh, đổi ngay không cần khởi động lại |
| Dòng lệnh `switch-sound` | `list` / `move` / `default` / `volume` / `mute` / `port` / `watch` |

## Giao diện

<table>
  <tr>
    <td width="50%"><img src="docs/images/thiet-bi.png" alt="Thiết bị phát"><p align="center"><b>Thiết bị</b>: thiết bị mặc định và âm lượng</p></td>
    <td width="50%"><img src="docs/images/cai-dat.png" alt="Cài đặt chung"><p align="center"><b>Cài đặt</b>: ngôn ngữ, khởi động, bộ xử lý</p></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/images/nhan-dang.png" alt="Model nhận dạng"><p align="center"><b>Nhận dạng</b>: tải và quản lý model trên máy</p></td>
    <td width="50%"><img src="docs/images/ai-api.png" alt="Nhà cung cấp AI"><p align="center"><b>AI API</b>: kết nối nhà cung cấp AI</p></td>
  </tr>
</table>

<p align="center">
  <img src="docs/images/popup-khay.png" alt="Popup trên icon khay" width="359"><br>
  <b>Popup khay</b>: bấm icon khay để đổi thiết bị mặc định và thiết bị của từng ứng dụng mà không cần mở cửa sổ chính
</p>

## Cài đặt

| Nền tảng | Gói | Cách cài |
|---|---|---|
| Ubuntu, Linux Mint, Debian | `.deb` | `sudo apt install ./switch-sound_*_amd64.deb` |
| Fedora, RHEL / Alma / Rocky 8+ | `.rpm` | `sudo dnf install ./switch-sound-*.x86_64.rpm` |
| openSUSE | `.rpm` | `sudo zypper install ./switch-sound-*.x86_64.rpm` |
| Mọi distro (cả Arch) | `.AppImage` | `chmod +x switch-sound-*.AppImage && ./switch-sound-*.AppImage` |
| Linux, không cần sudo | `.tar.gz` | giải nén rồi `./install.sh --autostart` |
| Windows 10 2004+ / 11 | `setup.exe` / `.zip` | chạy trình cài đặt (không cần quyền quản trị) |
| macOS 14.2+ | `.dmg` | mở `.dmg`, kéo **Switch Sound** vào **Applications** |

<details>
<summary>Ghi chú khi cài</summary>

- AppImage: `./switch-sound-*.AppImage cli list` chạy công cụ dòng lệnh; máy không có FUSE thì thêm `--appimage-extract-and-run`.
- Whisper chạy GPU cần driver Vulkan (`mesa-vulkan-drivers` hoặc driver NVIDIA); không có thì chạy CPU.
- Windows chưa ký số: SmartScreen cảnh báo ở lần đầu → **Thông tin thêm** → **Vẫn chạy**.
- macOS không ký bằng Apple Developer ID: chuột phải vào app → **Mở** → **Mở**, hoặc
  `xattr -dr com.apple.quarantine "/Applications/Switch Sound.app"`.

</details>

## Build từ mã nguồn

### Linux

Build trong Docker, máy không cần cài Rust hay thư viện `-dev`. Đã thử trên Linux Mint 22.3 (Cinnamon).

```bash
./build.sh                 # cargo build --release trong container -> target/release/
./build.sh test            # chạy test
./build-deb.sh             # dist/switch-sound_<version>_amd64.deb (Debian 12, glibc 2.36: Ubuntu 22.04+, Mint 21+)
./install.sh --autostart   # cài cho người dùng hiện tại từ target/release (không cần sudo)
```

**Bản chạy trên nhiều distro (glibc 2.28)**: Ubuntu 20.04+, Linux Mint 20+, Debian 10+, Fedora,
RHEL / AlmaLinux / Rocky 8+, openSUSE Leap 15.x / Tumbleweed, Arch.

```bash
./build-portable.sh            # build trong AlmaLinux 8 (manylinux_2_28), kiểm tra glibc, đóng gói tất cả
./build-portable.sh build      # chỉ build + in phiên bản GLIBC / GLIBCXX cao nhất mỗi binary cần
./build-portable.sh package    # chỉ đóng gói lại từ lần build trước
```

| File trong `dist/` | Dùng cho |
|---|---|
| `switch-sound-<version>-x86_64.AppImage` | mọi distro, không cần cài |
| `switch-sound-<version>-1.x86_64.rpm` | Fedora, RHEL / AlmaLinux / Rocky 8+, openSUSE |
| `switch-sound_<version>-1_amd64.deb` | Ubuntu, Linux Mint, Debian |
| `switch-sound-<version>-linux-x86_64.tar.gz` | cài cho riêng người dùng bằng `install.sh` |

- Build ở `.cache/target-portable`, không đụng `./target`. Mặc định 4 luồng (`JOBS=8 ./build-portable.sh` để đổi).
- Lần đầu mất thêm khoảng 15 phút để dựng image (build `glslc` từ mã nguồn vì AlmaLinux 8 không có sẵn).
- Gói không kèm thư viện âm thanh, đồ hoạ, Vulkan: dùng của máy (PulseAudio/PipeWire, Mesa, driver GPU).

### Windows

Build trên máy Windows 10 2004+ / Windows 11 x64, không build chéo từ Linux.

1. Cài công cụ (PowerShell, mở lại cửa sổ sau khi cài xong):

   ```powershell
   winget install Rustlang.Rustup
   rustup default stable-x86_64-pc-windows-msvc
   winget install Microsoft.VisualStudio.2022.BuildTools --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
   winget install LLVM.LLVM
   winget install Kitware.CMake
   winget install KhronosGroup.VulkanSDK
   winget install Git.Git
   winget install NSIS.NSIS
   ```

2. Build và đóng gói:

   ```powershell
   powershell -ExecutionPolicy Bypass -File .\build-windows.ps1                  # build + .zip + trình cài đặt
   powershell -ExecutionPolicy Bypass -File .\build-windows.ps1 -Jobs 4          # giới hạn số job
   powershell -ExecutionPolicy Bypass -File .\build-windows.ps1 -SkipInstaller   # không cần NSIS
   ```

   Script kiểm tra đủ công cụ trước khi build (thiếu thì in lệnh `winget` để cài).

   | Kết quả trong `dist\` | Nội dung |
   |---|---|
   | `switch-sound-windows-x64\` | 4 file `.exe`, DLL đi kèm, giấy phép, icon |
   | `switch-sound-<version>-windows-x64.zip` | bản chạy không cần cài |
   | `switch-sound-<version>-windows-x64-setup.exe` | trình cài đặt cho người dùng hiện tại, tuỳ chọn khởi động cùng Windows |

<details>
<summary>Giới hạn đã biết trên Windows</summary>

- **Phát một ứng dụng ra nhiều thiết bị** (thử nghiệm): Switch Sound thu ứng dụng (process loopback) rồi phát lại ra
  từng thiết bị, chậm khoảng 20–50 ms. Chọn một thiết bị thì chuyển thẳng, không trễ.
  - Có **VB-Cable**: bản gốc được đưa vào "CABLE Input" (không ra loa), mọi thiết bị chọn đều phát bản sao nên khớp nhau.
    Voicemeeter: chỉ dùng khi đặt `SWITCH_SOUND_PARK_DEVICE=<một phần tên>` (VD `voicemeeter aux`)
    và đã tắt đường từ đầu vào đó ra loa.
  - Không có: bản gốc phát thẳng ra thiết bị đầu tiên, các thiết bị còn lại chậm hơn chút.
  - Switch Sound bị tắt đột ngột khi đang dùng VB-Cable: ứng dụng vẫn phát vào VB-Cable. Chọn lại thiết bị trong
    Switch Sound hoặc Cài đặt > Âm thanh > Volume mixer.
  - Chưa chỉnh âm lượng / tắt tiếng cho cả nhóm thiết bị (chỉnh từng thiết bị).
- Chuyển thiết bị cho từng app và đặt thiết bị mặc định dùng **API không công khai** của Windows
  (`IAudioPolicyConfigFactory`, `IPolicyConfig`, như EarTrumpet / SoundSwitch). Bản Windows sau có thể đổi,
  khi đó thao tác báo lỗi chứ không hỏng gì.
- Không có trạng thái cắm / rút jack và đổi cổng: mỗi cổng (loa, tai nghe) là một thiết bị riêng.
- Phụ đề thu âm theo tiến trình: trình duyệt chỉ có một luồng âm thanh cho mọi tab.
- Tên bài / ảnh bìa lấy qua SMTC, ghép theo tên ứng dụng; không nhớ thiết bị theo từng tab. Firefox không ghép được.

</details>

### macOS

Hỗ trợ **macOS 14.2 trở lên** (Apple Silicon và Intel). Build trực tiếp trên máy Mac, không qua Docker.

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

   Script build 4 binary, ghép `lipo`, tạo `.app` (Info.plist, icon, thông báo xin quyền tiếng Việt / tiếng Anh),
   ký ad-hoc và tạo `.dmg`. Lệnh dòng lệnh nằm trong gói: `/Applications/Switch Sound.app/Contents/MacOS/switch-sound`.

<details>
<summary>Quyền cần cấp và khác biệt so với Linux</summary>

**Quyền**

- **Ghi âm thanh hệ thống**: macOS hỏi ở lần đầu chuyển âm thanh của một ứng dụng hoặc bật phụ đề. Chưa cấp thì ứng dụng
  được chuyển sẽ im lặng. Bật lại ở *Cài đặt hệ thống → Quyền riêng tư & Bảo mật → Ghi màn hình & âm thanh hệ thống →
  Chỉ ghi âm thanh hệ thống*.
- App ký ad-hoc nên **mỗi lần build lại** macOS coi là app mới: phải cấp lại quyền
  (`tccutil reset AudioCapture dev.switch-sound.SwitchSound`).

**Khác với Linux**

- Chuyển ứng dụng dùng Core Audio process tap: Switch Sound tắt tiếng bản gốc và tự phát lại ra thiết bị chọn
  (chậm hơn khoảng 10–30 ms). Chỉ có hiệu lực khi app đang chạy; thoát app thì các ứng dụng về thiết bị của chúng.
  Lệnh `switch-sound move` / `volume` / `mute` trên macOS giữ chạy tới khi Ctrl+C.
- Phát ra nhiều thiết bị: aggregate device có bù lệch đồng hồ.
- Âm lượng riêng từng ứng dụng: khi mức khác 100% thì âm thanh đi qua process tap (chậm thêm 10–30 ms).
  Chrome gộp mọi tab thành một luồng.
- Không có: đổi cổng / nhận biết cắm tai nghe, tên bài / ảnh bìa.
- Whisper chạy GPU qua **Metal**; dịch (CTranslate2) dùng Apple Accelerate.

</details>

## Cấu trúc mã nguồn

| Thư mục | Nội dung |
|---|---|
| `crates/core` | Điều khiển âm thanh: PulseAudio (Linux), WASAPI (Windows), Core Audio + process tap (macOS); thiết bị, luồng, sink gộp, quy tắc, theo dõi sự kiện |
| `crates/cli` | Công cụ dòng lệnh `switch-sound` |
| `crates/app` | Giao diện Slint (`switch-sound-gui`), icon khay, phụ đề, cài đặt |
| `crates/caption` | Phụ đề: thu âm từng luồng, nhận dạng, phiên phụ đề, tải model, xuất file |
| `crates/ai` | Kết nối nhà cung cấp AI: dịch, tóm tắt, nhận dạng qua API |
| `crates/translate` | Tiến trình dịch `switch-sound-translate` (CTranslate2) |
| `crates/whisper-engine` | Tiến trình nhận dạng `switch-sound-whisper` (whisper.cpp, Vulkan / Metal) |
| `research/` | Mã đo hiệu năng, không thuộc app |

Dịch và Whisper chạy ở tiến trình riêng vì các thư viện C++ dựng sẵn (onnxruntime, ggml, sentencepiece)
không chạy chung một tiến trình được.

## Giấy phép

MIT (xem [`LICENSE`](LICENSE)). Font Be Vietnam Pro theo giấy phép OFL (`crates/app/ui/fonts/OFL.txt`).
Model AI có giấy phép riêng (Apache-2.0 / MIT), được tải về khi dùng.

## Xu hướng

<a href="https://star-history.com/#tandat2909/Switch-Sound-Live-Caption&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=tandat2909/Switch-Sound-Live-Caption&type=Date&theme=dark">
    <img alt="Biểu đồ số sao theo thời gian" src="https://api.star-history.com/svg?repos=tandat2909/Switch-Sound-Live-Caption&type=Date" width="100%">
  </picture>
</a>

<div align="center">

Nếu Switch Sound có ích, hãy cho dự án một ⭐ trên GitHub.

</div>
