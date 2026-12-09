# Switch Sound — Live Caption

Ứng dụng Linux (Rust + Slint; bản Windows đang thử nghiệm) để **chọn thiết bị phát âm thanh cho từng ứng dụng / từng luồng**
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
- **Lịch sử phụ đề**: mỗi lần bật phụ đề là một phiên, câu gốc và bản dịch lưu vào SQLite trên máy
  (`~/.local/share/switch-sound/history.db`); xem dạng hội thoại, tìm kiếm, xuất `.md`, xoá phiên.
- Nhận dạng: Zipformer streaming (sherpa-onnx, CPU) hoặc Whisper (whisper.cpp, CPU hoặc **GPU mọi hãng qua Vulkan**).
- Dịch: Opus-MT / M2M100 qua CTranslate2. Model tải về khi dùng lần đầu; có trang quản lý và thêm model riêng.
- **AI API (tuỳ chọn, gửi dữ liệu ra ngoài)**: kết nối OpenAI, Claude, Gemini, OpenRouter, Groq, Ollama, LM Studio…
  để dịch phụ đề bằng LLM, tóm tắt phụ đề dạng trò chuyện (việc cần làm, các bước, ý chính, email hoặc yêu cầu riêng; sửa Markdown, sửa phụ đề làm ngữ cảnh, tìm theo chữ / khung giờ), và nhận dạng giọng nói qua API: **theo câu**
  (`/audio/transcriptions`: OpenAI, Groq) hoặc **realtime qua WebSocket** (OpenAI Realtime: chữ hiện ngay khi đang nói).
- Công cụ dòng lệnh `switch-sound` (list / move / default / volume / mute / port / watch).

## Yêu cầu

- Linux x86_64 dùng PipeWire (pipewire-pulse) hoặc PulseAudio.
- Đã thử trên Linux Mint 22.3 (Cinnamon).
- Bản build portable (`./build-portable.sh`, glibc 2.28) chạy trên Ubuntu 20.04+, Linux Mint 20+, Debian 10+,
  Fedora, RHEL / AlmaLinux / Rocky 8+, openSUSE Leap 15.x / Tumbleweed, Arch.
  Bản `./build-deb.sh` (Debian 12, glibc 2.36) chỉ chạy trên Ubuntu 22.04+, Linux Mint 21+, Debian 12+.
- Whisper chạy GPU cần driver Vulkan của máy (`mesa-vulkan-drivers` hoặc driver NVIDIA); không có thì chạy CPU.
- Windows 10 2004+ / Windows 11 x64 (thử nghiệm, xem [Build trên Windows](#build-trên-windows)).
- macOS 14.2+ (Apple Silicon / Intel): build trên máy Mac, xem [Build trên macOS](#build-trên-macos).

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

## Build trên Windows

Bản Windows (thử nghiệm) build tay trên máy Windows 10 2004+ / Windows 11 x64, không build chéo từ Linux.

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
   powershell -ExecutionPolicy Bypass -File .\build-windows.ps1            # build + .zip + trình cài đặt
   powershell -ExecutionPolicy Bypass -File .\build-windows.ps1 -Jobs 4    # giới hạn số job
   powershell -ExecutionPolicy Bypass -File .\build-windows.ps1 -SkipInstaller   # không cần NSIS
   ```

   Script kiểm tra đủ công cụ trước khi build (thiếu thì in lệnh `winget` để cài). Kết quả trong `dist\`:

   | File | Nội dung |
   |---|---|
   | `switch-sound-windows-x64\` | 4 file `.exe` (`switch-sound-gui`, `switch-sound`, `switch-sound-translate`, `switch-sound-whisper`), DLL đi kèm, giấy phép, icon |
   | `switch-sound-<version>-windows-x64.zip` | bản chạy không cần cài |
   | `switch-sound-<version>-windows-x64-setup.exe` | trình cài đặt (cho người dùng hiện tại, không cần quyền quản trị; tuỳ chọn khởi động cùng Windows) |

Giới hạn đã biết trên Windows:

- **Chưa ký số**: lần đầu chạy, SmartScreen cảnh báo → "Thông tin thêm" → "Vẫn chạy".
- **Phát một ứng dụng ra nhiều thiết bị** (thử nghiệm): Switch Sound thu ứng dụng (process loopback) rồi phát lại ra
  từng thiết bị, chậm khoảng 20–50 ms. Chọn một thiết bị thì chuyển thẳng, không trễ.
  - Có **VB-Cable** (vb-audio.com/Cable): bản gốc được đưa vào "CABLE Input" (không ra loa), mọi thiết bị chọn đều phát
    bản sao nên khớp nhau. Voicemeeter: chỉ dùng khi đặt `SWITCH_SOUND_PARK_DEVICE=<một phần tên>` (VD `voicemeeter aux`)
    và đã tắt đường từ đầu vào đó ra loa.
  - Không có: bản gốc phát thẳng ra thiết bị đầu tiên, các thiết bị còn lại chậm hơn chút (hai loa cùng phòng nghe hơi vọng).
  - Switch Sound bị tắt đột ngột (kill / crash) khi đang dùng VB-Cable: ứng dụng vẫn phát vào VB-Cable (Windows nhớ thiết bị
    riêng của app). Chọn lại thiết bị trong Switch Sound hoặc Cài đặt > Âm thanh > Volume mixer.
  - Chưa chỉnh âm lượng / tắt tiếng cho cả nhóm thiết bị (chỉnh từng thiết bị).
- Chuyển thiết bị cho từng app và đặt thiết bị mặc định dùng **API không công khai** của Windows
  (`IAudioPolicyConfigFactory`, `IPolicyConfig`, như EarTrumpet / SoundSwitch). Bản Windows sau có thể đổi,
  khi đó thao tác báo lỗi chứ không hỏng gì. App tự chọn thiết bị trong cài đặt riêng của nó thì không đổi theo.
- Không có trạng thái cắm / rút jack từng cổng và đổi cổng: mỗi cổng (loa, tai nghe) là một thiết bị riêng.
- Phụ đề thu âm theo tiến trình (process loopback, Windows 10 2004+): trình duyệt chỉ có một luồng âm thanh cho mọi tab.
- Tên bài / ảnh bìa lấy qua SMTC, ghép theo tên ứng dụng; không nhớ thiết bị theo từng tab. Firefox không ghép được.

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
- Âm lượng / tắt tiếng riêng từng ứng dụng (tới 150%): macOS không có API cho việc này, nên âm thanh của ứng dụng đi
  qua cùng process tap rồi được nhân hệ số khi phát lại. Khi mức khác 100% thì chậm thêm khoảng 10–30 ms; về 100%
  thì ứng dụng phát thẳng lại. App Switch Sound nhớ mức của từng ứng dụng (trong `config.json`) và áp lại khi ứng dụng phát lại hoặc khi mở lại
  Switch Sound; thoát Switch Sound thì các ứng dụng phát thẳng ở 100%.
  Lệnh `switch-sound volume` / `mute` trên macOS giữ chạy tới khi Ctrl+C. Chrome gộp mọi tab thành một luồng.
- Không có: đổi cổng / nhận biết cắm tai nghe, tên bài / ảnh bìa (macOS không có API công khai tương đương MPRIS).
- Whisper chạy GPU qua **Metal**; dịch (CTranslate2) dùng Apple Accelerate.

## Cấu trúc

| Thư mục | Nội dung |
|---|---|
| `crates/core` | Điều khiển âm thanh: PulseAudio (Linux), WASAPI (Windows), Core Audio + process tap (macOS); thiết bị, luồng, sink gộp, quy tắc, theo dõi sự kiện |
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
