# Kế hoạch triển khai: đa nền tảng, AI API, đa ngôn ngữ

> Cập nhật: 2026-12-09 · Trạng thái: **đã viết code đủ các giai đoạn** (PR #1–#23 trên GitHub).
> - **Linux**: đã build và chạy thử.
> - **macOS** (mục 6): **đã build và chạy trên máy Mac thật** (Apple Silicon, macOS 26): `.app` + `.dmg`, giao diện,
>   chuyển ứng dụng ra 1 / 2 thiết bị, phụ đề, âm lượng từng ứng dụng. Bản universal (arm64 + x86_64) build được;
>   chưa chạy thử trên máy Mac Intel.
> - **Windows** (mục 1.5): code Rust của dự án **biên dịch được trên máy Windows thật** (nhánh `fix/windows-build`);
>   **chưa ra đủ 4 file `.exe`, chưa chạy thử**.

Ba mục lớn:

1. Build app cho **macOS, Windows, Linux** (Linux chạy được trên nhiều distro).
2. Tích hợp **AI API**: tab cài đặt riêng, interface chung cho các nhà cung cấp, logo, kết nối nhanh hoặc cấu hình tay, tuỳ chọn hiện đúng theo khả năng từng nhà cung cấp.
3. **Đa ngôn ngữ**: tiếng Việt (ngôn ngữ gốc, ưu tiên) và tiếng Anh, dịch toàn bộ app.

---

## 1. Build cho macOS, Windows, Linux

### 1.1 Hiện trạng và phần phải viết lại

| Thành phần | Hiện tại (Linux) | macOS | Windows |
|---|---|---|---|
| Giao diện Slint | chạy | chạy | chạy |
| Nhận dạng (sherpa-onnx), Whisper, dịch (CTranslate2) | chạy, tiến trình riêng | có bản mac; Whisper dùng **Metal** thay Vulkan | có bản Windows; Whisper dùng Vulkan |
| **Điều khiển âm thanh** (`crates/core`) | giao thức PulseAudio | **viết mới** bằng CoreAudio | **viết mới** bằng WASAPI |
| Thu âm từng luồng (phụ đề) | `pa_stream_set_monitor_stream` | Core Audio Process Tap (macOS **14.2+**) | Process Loopback (Windows 10 **2004+**) |
| Icon khay | tự viết qua D-Bus (StatusNotifierItem) | crate `tray-icon` | crate `tray-icon` |
| Tên bài / ảnh bìa (MPRIS) | D-Bus | không có API công khai → tắt tính năng | SMTC (`GlobalSystemMediaTransportControls`) |
| Kiểu cửa sổ (popup khay, phụ đề nổi) | gắn chặt X11 (window type, override-redirect) | NSWindow mức floating | `WS_EX_TOPMOST`, `WS_EX_NOACTIVATE`, `WS_EX_TOOLWINDOW` |
| Hộp thoại chọn thư mục / file | `zenity` | crate `rfd` | crate `rfd` |
| Mở thư mục, danh sách font | `xdg-open`, `fc-list` | crate `opener`, `fontdb` | như mac |

### 1.2 Chuyển âm thanh từng ứng dụng: mỗi hệ điều hành một kiểu

- **Linux**: giữ nguyên (PipeWire / PulseAudio).
- **Windows**:
  - Đổi thiết bị phát cho từng app qua API không công khai `IAudioPolicyConfig` (EarTrumpet, SoundSwitch đang dùng), từ Windows 10 1803.
  - **Không có** sẵn "một app phát ra nhiều thiết bị": phải thu âm (loopback) rồi phát lại ra thiết bị thứ hai, nên trễ khoảng 20–50 ms. Đã làm: xem mục 1.5.
- **macOS**:
  - Không có API đổi thiết bị cho từng app.
  - Cách khả thi không cần driver: **Core Audio Tap** (macOS 14.2+). Thu âm app, tắt tiếng bản gốc, phát lại ra thiết bị chọn. Cách này cũng làm được phát ra nhiều thiết bị.
  - Cần người dùng cấp quyền "Ghi âm thanh hệ thống".
  - macOS cũ hơn phải cài driver âm thanh ảo (kiểu BlackHole). Đề xuất **không hỗ trợ**.
- **Vì sao "phát ra nhiều thiết bị" bị trễ trên Windows/macOS**:
  - Nguyên nhân gốc: mỗi card âm thanh có đồng hồ phần cứng riêng (lệch vài phần triệu), nên phát một tín hiệu ra hai card thì phần mềm nào cũng phải đệm rồi resample để bù lệch.
  - Linux (PipeWire) cũng vậy: sink gộp resample và đệm khoảng một chu kỳ (~20 ms với 1024/48 kHz). PipeWire tự lo nên ít ai để ý.
  - Windows/macOS chỉ cho mỗi app phát ra một thiết bị. Bản thứ hai phải đi đường vòng: thu lại (gói khoảng 10 ms) → bộ đệm chống lệch đồng hồ giữa hai thiết bị (10–30 ms) → phát ra (khoảng 10 ms). Tổng chậm hơn bản gốc khoảng 20–50 ms; hai loa cùng phòng nghe hơi vọng.
  - **Hướng xử lý đề xuất**: khi người dùng chọn từ 2 thiết bị trở lên, tắt tiếng bản gốc và Switch Sound tự phát cả hai bản. Hai bản đi cùng một đường nên khớp nhau; cả âm thanh chậm đều khoảng 20–50 ms so với hình (dưới khoảng 45 ms hầu như không nhận ra).
  - Chọn một thiết bị thì vẫn chuyển thẳng, không trễ.
  - macOS có aggregate device tự bù lệch đồng hồ, nên dễ hơn Windows.
- **Không can thiệp ở mức driver trên Windows** (quyết định 2026-12-09):
  - Driver âm thanh ảo chạy kernel phải được Microsoft ký (chứng chỉ EV, Partner Center). Dự án không mua chứng chỉ, nên driver chỉ chạy ở chế độ test-signing; lỗi driver có thể gây màn hình xanh.
  - APO chỉ xử lý âm thanh trên một thiết bị, không đẩy sang thiết bị khác được.
  - Sửa driver của hãng card thì không làm được.
  - Chèn DLL vào app thì bị antivirus và anti-cheat chặn.
  - Làm ở driver vẫn trễ vì lệch đồng hồ giữa các card (Voicemeeter cũng trễ hàng chục ms).
  - **Hỗ trợ tuỳ chọn**: nếu máy đã cài sẵn **VB-Cable / Voicemeeter** (driver đã được ký), app nhận ra và cho dùng làm thiết bị trung gian.
- **Nhận biết cắm tai nghe**: Windows/macOS chỉ biết thiết bị xuất hiện hay mất. Không có trạng thái jack từng cổng như PulseAudio.

### 1.3 Kiến trúc: interface chung theo nền tảng

```rust
trait AudioBackend {
    fn capabilities(&self) -> Caps;   // per_app_route, multi_device, jack_detect, per_stream_capture
    fn devices(&mut self) -> Result<Vec<Device>>;
    fn streams(&mut self) -> Result<Vec<Stream>>;          // Windows: audio session; mac: process
    fn route(&mut self, stream: &Stream, targets: &[DeviceId]) -> Result<()>;
    fn set_volume(&mut self, ..); fn set_mute(&mut self, ..); fn set_default(&mut self, ..);
    fn events(&mut self) -> Receiver<Event>;
}
trait StreamCapture { fn start(stream: &Stream, tx: Sender<CaptureEvent>) -> Handle; } // cho phụ đề
trait MediaInfo { fn sessions(&self) -> Vec<MediaSession>; }                         // MPRIS / SMTC / (mac: không)
```

- Code hiện tại → `backend/pulse.rs`; thêm `backend/wasapi.rs`, `backend/coreaudio.rs`.
- Giao diện đọc `capabilities()` để **ẩn tính năng nền tảng không làm được**, ví dụ phát ra nhiều thiết bị hay trạng thái jack.
- Các phần đang gắn X11 (`window_kind.rs`, `tray_popup.rs`, `sni.rs`) tách theo `cfg(target_os)`.

### 1.4 Đóng gói và build

| Nền tảng | Build ở đâu | Gói | Lưu ý |
|---|---|---|---|
| Linux | Docker, hạ base image xuống **glibc 2.28** (manylinux_2_28 / AlmaLinux 8) để chạy nhiều distro | `.deb`, `.rpm`, **AppImage**, `.tar.gz` (đã có: `./build-portable.sh`); Flatpak (sau, cần `--socket=pulseaudio`) | Arch: AUR từ AppImage. Wayland không cho tự đặt vị trí cửa sổ nên phụ đề nổi và popup khay chạy qua XWayland |
| Windows | **Build tay trên máy Windows** (MSVC) bằng `build-windows.ps1`. Không cross-compile từ Linux vì thư viện C++ (sherpa, whisper, ct2) khó build chéo | `.zip` + trình cài đặt NSIS (`packaging/windows/switch-sound.nsi`, `makensis`) | Không ký số thì SmartScreen cảnh báo |
| macOS | **trên máy Mac**: `build-macos.sh` build arm64 + x86_64, ghép `lipo` thành universal, tạo `.app` và `.dmg` | `.dmg` | Cần `NSAudioCaptureUsageDescription`. Muốn mở không bị chặn: ký và notarize bằng Apple Developer ID (99 USD/năm) |

### 1.5 Tiến độ Windows (giai đoạn 4)

> Cập nhật 2026-12-09. Code đã viết (PR #8, #12). Trên máy Windows thật (Windows 11, MSVC, nhánh `fix/windows-build`):
> code Rust của dự án (core, caption, app, cli) **biên dịch được**, đã có `switch-sound-gui.exe` và `switch-sound.exe`;
> **chưa ra `switch-sound-translate.exe` / `switch-sound-whisper.exe`, chưa chạy thử app**. Ba vấn đề build đã gặp:
> đường dẫn quá 260 ký tự (sửa: thư mục build ngắn + CMake dùng Ninja), lệch runtime C `/MT` – `/MD` khi link tiến trình
> dịch (sửa: build riêng với `crt-static`, chưa kiểm chứng), cảnh báo `LNK4098` (chưa xử lý).

| Phần | File | Trạng thái |
|---|---|---|
| Backend WASAPI: thiết bị, âm lượng / tắt tiếng thiết bị, thiết bị mặc định (`IPolicyConfig`), luồng = phiên âm thanh, âm lượng / tắt tiếng luồng, chuyển app sang thiết bị khác (`IAudioPolicyConfigFactory`), theo dõi thay đổi (hỏi lại mỗi 500 ms) | `crates/core/src/backend/wasapi.rs`, `wasapi_util.rs` | Đã viết. `cargo check --target x86_64-pc-windows-gnu` cho `core` + `cli` qua; phần thuần có test chạy trên Linux |
| `Caps` Windows: `per_app_route`, `stream_volume`, `set_default`, `per_stream_capture`, `multi_device` bật; `jack_detect`, `port_switch` tắt | `wasapi.rs` | Đã viết. Giao diện đọc `capabilities()` để ẩn tính năng (PR #9) |
| Thu âm từng app cho phụ đề: process loopback, f32 mono 16 kHz | `crates/caption/src/capture/wasapi.rs`, `convert.rs` | Đã viết, kiểm tra kiểu bằng crate tạm (crate `caption` không build chéo được vì thư viện C++) |
| Tên bài / ảnh bìa: SMTC | `crates/app/src/media/smtc.rs`, `smtc_match.rs` | Đã viết, kiểm tra kiểu bằng crate tạm. Không nhớ thiết bị theo tab |
| Icon khay: crate `tray-icon` (chuột trái mở / ẩn, chuột phải mở `TrayPopup`) | `crates/app/src/tray_win.rs` | Đã viết, kiểm tra kiểu bằng crate tạm (Slint giả) |
| Phụ thuộc chỉ của Linux (`libpulse`, `zbus`) không kéo vào bản Windows; Whisper giữ Vulkan; GPU = có `vulkan-1.dll` | `Cargo.toml` các crate, `caption/src/gpu.rs` | Đã làm |
| Không mở cửa sổ console (subsystem windows, `CREATE_NO_WINDOW` cho tiến trình Whisper / dịch) | `app/src/main.rs`, `caption/src/lib.rs` | Đã làm |
| Script build + đóng gói: kiểm tra công cụ, `cargo build --release`, gom file vào `dist\switch-sound-windows-x64\`, `.zip`, trình cài đặt NSIS | `build-windows.ps1`, `packaging/windows/switch-sound.nsi` | Đã viết; script NSIS đã thử biên dịch bằng `makensis` trên Linux, script PowerShell đã kiểm tra cú pháp |
| Phát ra nhiều thiết bị (thu lại + phát lại ở chế độ người dùng), nhận VB-Cable / Voicemeeter | `crates/core/src/backend/wasapi_route.rs`, `wasapi_mix.rs`, `wasapi.rs` | Đã viết (nhánh `feat/windows-multidevice`), `cargo check --target x86_64-pc-windows-gnu` qua; phần thuần (đệm, bù lệch đồng hồ, đổi định dạng, chọn nơi đỗ) có test chạy trên Linux. **Chưa chạy trên máy Windows** |
| Giao diện ẩn tính năng theo `capabilities()` | `crates/app` | Đã làm (PR #9) |

**Phát ra nhiều thiết bị trên Windows** (quyết định 3, mục 5):

- Giả lập `module-combine-sink` như bản macOS: `load_module` tạo một *thiết bị gộp ảo* (index từ `COMBO_INDEX_BASE`, có `combo_members`), hiện trong `devices()`, gỡ bằng `unload_module` / `routing::cleanup_combos`. `routing.rs` và `engine.rs` không đổi.
- `move_stream` vào thiết bị gộp: mở một luồng làm việc riêng cho ứng dụng đó (COM riêng, dừng và `join` khi gỡ route / thoát app):
  - **Thu** bằng process loopback (`AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`, kèm tiến trình con), xin f32 stereo cùng tần số với thiết bị phát đầu, Windows tự chuyển (`AUTOCONVERTPCM`); không được thì PCM 16 bit stereo 44,1 / 48 kHz.
  - **Phát** ra từng thiết bị bằng `IAudioClient` chế độ shared (f32 stereo + `AUTOCONVERTPCM`; không được thì theo định dạng chung của thiết bị, tự đổi kênh / kiểu mẫu). Giữ sẵn khoảng 20 ms (ít nhất 2 chu kỳ thiết bị) trong buffer của thiết bị.
  - **Đệm chống giật** cho mỗi thiết bị: chờ đủ 20 ms rồi mới phát; bù lệch đồng hồ bằng resample thích ứng (nội suy tuyến tính, lệch tối đa ±0,5% — đồng hồ card thật lệch cỡ 0,01–0,02%); quá 200 ms thì bỏ phần cũ; cạn thì phát im lặng rồi chờ đủ lại.
  - Thiết bị bị rút ra: bỏ thiết bị đó, các thiết bị khác phát tiếp; không còn thiết bị nào thì route dừng, ứng dụng về thiết bị cũ, watcher áp lại quy tắc.
- **Tắt bản gốc**: process loopback thu *sau* âm lượng / tắt tiếng của phiên (Volume Mixer) — người dùng OBS báo "Application Audio Capture" nhỏ đi khi hạ âm lượng app trong Volume Mixer ([OBS forum](https://obsproject.com/forum/threads/bypass-windows-volume-level-in-capture.176825/)); tắt tiếng thiết bị cũng làm loopback im trên một số driver Windows 11 ([OBS forum](https://obsproject.com/forum/threads/how-to-make-obs-capture-full-windows-volume-despite-muted.162766/), [Intel forum](https://community.intel.com/t5/Graphics/Intel-SST-audio-device-driver-behaviour-on-mute-unmute/m-p/1629268)). Vì vậy **không** tắt tiếng phiên / thiết bị, mà đổi thiết bị riêng của ứng dụng (cùng API `IAudioPolicyConfigFactory` như chuyển một thiết bị) sang:
  1. **Nơi đỗ không ra loa**: VB-Cable ("CABLE Input", cả CABLE-A/B, Hi-Fi Cable) nếu máy đã cài; hoặc thiết bị chỉ định bằng biến môi trường `SWITCH_SOUND_PARK_DEVICE` (id endpoint hoặc một phần tên, VD `voicemeeter aux`). Mọi thiết bị chọn đều nhận bản sao của Switch Sound nên **khớp nhau**, cả âm thanh chậm khoảng 20–50 ms. Voicemeeter không tự chọn vì nó thường trộn đầu vào ra loa thật (bus A1): chỉ dùng khi người dùng chỉ định (và đã tắt bus ra loa của đầu vào đó).
  2. **Không có nơi đỗ**: bản gốc phát thẳng ra thiết bị đầu tiên (không trễ), các thiết bị còn lại nhận bản sao chậm hơn khoảng 20–50 ms (hai loa cùng phòng nghe hơi vọng; tai nghe + loa ở hai phòng thì không sao). Không đẩy bản gốc sang một thiết bị thật khác vì có thể phát ra loa người dùng không chọn.
  - Gỡ route (chọn lại một thiết bị, gỡ thiết bị gộp, thoát app / CLI bình thường): đặt lại thiết bị riêng của ứng dụng như trước khi route.
  - Thu loopback của chính endpoint VB-Cable (khi Windows không có process loopback) chỉ dùng làm dự phòng; cách này thu chung mọi ứng dụng đang phát vào cable.
- Hạn chế:
  - App Switch Sound bị kill / crash khi đang đỗ bản gốc vào VB-Cable: Windows **nhớ** thiết bị riêng của ứng dụng, nên ứng dụng vẫn phát vào VB-Cable (im lặng) cho tới khi người dùng chọn lại thiết bị trong Switch Sound hoặc Cài đặt > Âm thanh > Volume mixer. CLI `move` nhiều thiết bị chờ Enter để thoát đúng cách (Ctrl+C thì không kịp trả lại).
  - Âm lượng / tắt tiếng thiết bị gộp chưa có (chỉnh từng thiết bị thành viên); âm lượng luồng vẫn chỉnh được (áp lên phiên, trước khi thu).
  - App tự chọn thiết bị trong cài đặt riêng của nó (không theo "mặc định") thì không đổi được nơi phát bản gốc: nghe cả bản gốc lẫn bản sao.
  - Mỗi ứng dụng một luồng làm việc; trình duyệt chỉ có một tiến trình âm thanh cho mọi tab.

Cần làm trên máy Windows thật:

- Build đủ workspace bằng `build-windows.ps1` (sherpa-onnx, CTranslate2, whisper.cpp + Vulkan với MSVC); sửa lỗi build nếu có.
- Kiểm tra từng tính năng: chuyển thiết bị theo app, thiết bị mặc định, âm lượng / tắt tiếng, phụ đề (process loopback), SMTC, icon khay, popup khay (vị trí theo DPI), phụ đề nổi.
- Kiểm tra IID của `IAudioPolicyConfigFactory` trên Windows 10 (trước và sau 21H2) và Windows 11.
- **Phát ra nhiều thiết bị** (bật `SWITCH_SOUND_DEBUG=1` để xem log mức đệm / bù lệch mỗi 10 giây):
  1. Chưa cài VB-Cable: phát nhạc (Spotify / trình duyệt), chọn 2 thiết bị (VD: loa máy + tai nghe Bluetooth) trong popup khay. Nghe được ở cả hai; thiết bị đầu phát thẳng, thiết bị sau chậm hơn chút. Danh sách luồng hiện ứng dụng ở thiết bị gộp, không hiện luồng của chính Switch Sound.
  2. Cài VB-Cable (vb-audio.com/Cable), khởi động lại app, làm lại bước 1: bản gốc vào "CABLE Input" (Cài đặt > Âm thanh > Volume mixer thấy app ở CABLE Input), cả hai thiết bị phát khớp nhau, không vọng; ước lượng độ trễ so với hình (video YouTube) — mong đợi dưới khoảng 50 ms.
  3. Để chạy 30 phút: không rè / ngắt quãng; log `bù` nằm trong khoảng nhỏ (dưới ±0,05%), `underruns` / `dropped` không tăng đều.
  4. Chọn lại một thiết bị: ứng dụng chuyển thẳng, hết bản sao; kiểm tra trong Volume mixer app không còn ở CABLE Input.
  5. Rút một thiết bị (tắt tai nghe Bluetooth) khi đang phát ra hai thiết bị: thiết bị còn lại phát tiếp, quy tắc áp lại khi cắm lại.
  6. Tắt ứng dụng đang được phát ra nhiều thiết bị: sau vài giây route tự gỡ, không còn luồng làm việc (Task Manager > Chi tiết, thêm cột Threads: số luồng của `switch-sound-gui.exe` trở lại như trước).
  7. Thoát Switch Sound khi đang phát ra nhiều thiết bị: ứng dụng về thiết bị cũ, còn nghe được.
  8. CLI: `switch-sound move spotify "loa+tai"` giữ chạy, Enter thì ứng dụng về thiết bị cũ.
  9. Thiết bị khác tần số (44,1 kHz và 48 kHz), thiết bị 5.1 / 7.1, thiết bị mono (headset Bluetooth chế độ gọi): đều phát được, đúng tốc độ.
  10. Voicemeeter: `set SWITCH_SOUND_PARK_DEVICE=voicemeeter aux` trước khi mở app (đã tắt bus ra loa của đầu vào AUX): bản gốc vào Voicemeeter AUX, không nghe trùng.
  11. Thử phụ đề trên ứng dụng đang phát ra nhiều thiết bị (hai process loopback cùng một tiến trình).
- Cài / gỡ bằng trình cài đặt, khởi động cùng Windows, cảnh báo SmartScreen.

---

## 2. Tích hợp AI API

### 2.1 Gom nhà cung cấp theo chuẩn API

| Adapter | Nhà cung cấp |
|---|---|
| **OpenAI-compatible** (`/v1/chat/completions`, `/v1/models`, `/v1/audio/transcriptions`) | OpenAI (ChatGPT API), OpenRouter, Groq, DeepSeek, Mistral, xAI, Together, Fireworks, **local**: Ollama, LM Studio, llama.cpp server, vLLM, LocalAI, Jan |
| **Anthropic Messages** | Claude API |
| **Google Gemini** (`generateContent`, `streamGenerateContent`) | Gemini API |
| **Azure OpenAI** (URL theo deployment, `api-version`) | Azure |

Bốn adapter phủ hầu hết nhà cung cấp. Thêm nhà cung cấp mới thường chỉ cần một dòng cấu hình: tên, logo, base URL, adapter, khả năng.

### 2.2 Interface chung

```rust
trait AiProvider {
    fn caps(&self) -> AiCaps;   // chat, stream, translate, stt_file, stt_realtime, models_list, oauth
    fn list_models(&self) -> Result<Vec<ModelInfo>>;
    fn chat(&self, req: ChatRequest, on_token: Option<&dyn Fn(&str)>) -> Result<String>; // stream nếu có
    fn transcribe(&self, audio: &[f32]) -> Result<String>;          // nếu stt_file
    fn realtime(&self) -> Option<Box<dyn RealtimeStt>>;             // nếu stt_realtime
}
```

Lựa chọn trong app được lọc theo `caps`. Chỉ nhà cung cấp hỗ trợ tính năng mới hiện trong ô chọn tương ứng:

- **Dịch phụ đề**: "Dịch bằng: Opus-MT (máy) / Claude / GPT / Gemini / Ollama…". LLM dịch tốt hơn nhờ gửi kèm vài câu trước làm ngữ cảnh. Có streaming thì bản dịch hiện dần.
- **Nhận dạng giọng nói qua API**:
  - theo câu: OpenAI `gpt-4o-transcribe` / Whisper, Groq Whisper;
  - realtime: OpenAI Realtime, Gemini Live.
  - Hiện chung danh sách model với Zipformer và Whisper.
- **Tóm tắt nội dung phụ đề** (xem 2.4).

### 2.3 Tab "AI API" trong Cài đặt

- **Thẻ nhà cung cấp**: lưới thẻ có **logo**, trạng thái (chưa kết nối / đã kết nối / lỗi), nhãn khả năng (Chat · Stream · STT · Realtime).
- **Kết nối**:
  - **Bấm một lần**:
    - OpenRouter có OAuth PKCE thật: mở trình duyệt, cấp quyền, app nhận key.
    - Ollama, LM Studio, llama.cpp tự phát hiện ở localhost (cổng 11434, 1234, 8080).
  - **Claude, OpenAI, Gemini, Groq…**: không có OAuth cho app bên thứ ba. Nút "Lấy API key" mở đúng trang tạo key của hãng, người dùng dán key vào. Không giả lập đăng nhập.
  - **Cấu hình tay**: base URL, API key, model, header thêm (cho mọi server tương thích OpenAI).
- **Nút "Kiểm tra"**: gọi `list_models` hoặc một request nhỏ để xác nhận key.
- **Lưu key** trong keychain hệ điều hành (crate `keyring`: Keychain / Credential Manager / Secret Service), **không** ghi vào `config.json`.
- **Quyền riêng tư**: app đang quảng cáo "chạy hoàn toàn trên máy". Khi dùng API, cửa sổ phụ đề ghi rõ "Đang gửi tới …".
- **Logo**: dùng file SVG chính thức theo hướng dẫn thương hiệu của từng hãng, chỉ để nhận diện, không chỉnh sửa.

### 2.4 Tóm tắt và đề xuất hành động từ phụ đề

Thứ tự làm phần AI (quyết định 2026-12-09):

1. Dịch phụ đề.
2. Nhận dạng giọng nói qua API.
3. Tóm tắt nội dung phụ đề.

Tóm tắt không dừng ở một đoạn văn, mà ra **checklist hoặc đề xuất** tuỳ nội dung:

- **Tự nhận diện loại nội dung** từ phụ đề rồi chọn cách trình bày:

  | Loại nội dung | Kết quả |
  |---|---|
  | Cuộc họp / trao đổi công việc | Danh sách việc cần làm (ai, việc gì, hạn nếu có nhắc), các quyết định đã chốt, câu hỏi còn mở |
  | Bài giảng / video hướng dẫn | Ý chính, các bước làm theo dạng checklist, thuật ngữ cần nhớ |
  | Tin tức / podcast / phỏng vấn | Tóm tắt theo ý, nhân vật và số liệu được nhắc tới |
  | Nội dung khác | Tóm tắt ngắn kèm đề xuất "bạn có muốn…" (ví dụ tạo checklist, trích câu quan trọng) |

- **Người dùng yêu cầu**: ô nhập yêu cầu tự do, ví dụ "liệt kê các deadline", "viết email tóm tắt cho sếp"; kèm vài mẫu yêu cầu có sẵn.
- **Kết quả là checklist tương tác**:
  - tick được từng mục;
  - sao chép hoặc lưu kèm file phụ đề (`.md`);
  - mỗi mục có mốc thời gian trỏ về đoạn phụ đề gốc.
- **Phạm vi gửi đi**: toàn bộ phiên hoặc đoạn chọn. Phiên dài thì chia đoạn, tóm tắt từng đoạn rồi gộp (map-reduce), tránh vượt giới hạn ngữ cảnh của model.
- **Khả năng nhà cung cấp**: chỉ nhà cung cấp có `chat` mới hiện. Model hỗ trợ JSON / structured output dùng để ra checklist chuẩn; model không hỗ trợ thì phân tích Markdown.

### 2.5 Nhận dạng realtime qua WebSocket (OpenAI Realtime)

Theo tài liệu chính thức (developers.openai.com/api/docs/guides/realtime-transcription, `realtime-websocket`,
API reference "Realtime client events"), bản chính thức (GA), cập nhật 2026-12:

| Bước | Chi tiết |
|---|---|
| Kết nối | `wss://api.openai.com/v1/realtime?intent=transcription`, header `Authorization: Bearer <key>`. Địa chỉ lấy từ `base_url` của nhà cung cấp (`https://` → `wss://`, `http://` → `ws://`), nên dùng được server tương thích |
| Cấu hình phiên | `session.update` với `session.type = "transcription"`, `audio.input.format = {type: "audio/pcm", rate: 24000}`, `transcription = {model, language}`, `turn_detection = server_vad` (server tự cắt câu). Model mặc định `gpt-4o-transcribe` (ô "Model nhận dạng giọng nói" trống) |
| Gửi âm thanh | `input_audio_buffer.append`, PCM16 mono 24 kHz little-endian, base64, gói ~100 ms. Âm thanh thu 16 kHz f32 được nội suy lên 24 kHz |
| Nhận | `conversation.item.input_audio_transcription.delta` → chữ tạm; `.completed` → câu chốt; `input_audio_buffer.speech_started/stopped` → mốc thời gian câu (theo đồng hồ âm thanh của app); `error`, `...transcription.failed` → dòng lỗi dễ đọc |
| Nguồn dừng | gửi `input_audio_buffer.commit`, chờ câu cuối tối đa 8 s |
| Mất kết nối | báo một dòng lỗi, tự kết nối lại (chờ 2 s → 30 s) |
| Model không có server VAD (`gpt-live-transcribe`, `gpt-realtime-whisper`) | `turn_detection: null`, `languages: [..]`; app tự chốt câu sau ~0,7 s im lặng hoặc 15 s nói liền |

Giao thức beta cũ (`OpenAI-Beta: realtime=v1` + `transcription_session.update`) vẫn có trong code
(`Protocol::Beta`) cho server tương thích chưa theo bản GA; app dùng bản GA.

Bật: Cài đặt > AI API > kết nối OpenAI > "Dùng AI cho" > "Nhận dạng giọng nói bằng" chọn
"OpenAI · realtime (WebSocket)"; trong cửa sổ phụ đề chọn model "AI API realtime · OpenAI".

---

## 3. Đa ngôn ngữ (tiếng Việt là gốc, tiếng Anh là bản dịch)

### 3.1 Khối lượng

- Giao diện Slint: khoảng **140 chuỗi** (nhãn, tooltip, placeholder, mô tả).
- Code Rust: khoảng **190 chuỗi** người dùng nhìn thấy. Nhiều nhất ở `settings_page.rs`, `cli`, `core/backend.rs`, `captions.rs`, `download.rs`.

### 3.2 Cách làm

| Phần | Cách làm |
|---|---|
| **Ngôn ngữ gốc** | **Tiếng Việt** (quyết định 2026-12-09). Chuỗi trong code giữ tiếng Việt; tiếng Anh nằm trong file bản dịch |
| **Giao diện Slint** | `@tr("Ứng dụng đang phát")`; bản dịch `en.po` đóng gói vào app (`with_bundled_translations`); đổi ngôn ngữ ngay khi đang chạy bằng `slint::select_bundled_translation(..)`, **không cần khởi động lại**. Hỗ trợ số nhiều |
| **Chuỗi trong Rust** | Module `i18n` với macro `t!("…", args)`. Bản dịch `locales/en.toml` nhúng vào binary, không phụ thuộc gettext/libintl (dễ build Windows/macOS) |
| **Chọn ngôn ngữ** | Cài đặt > Chung > "Ngôn ngữ": Tiếng Việt (mặc định) / English / Theo hệ thống. "Theo hệ thống": máy tiếng Việt → Tiếng Việt, còn lại → English. Đọc ngôn ngữ hệ thống bằng crate `sys-locale` |
| **Ngoài app** | `.desktop` (Name/Comment theo ngôn ngữ), mô tả gói `.deb`/`.rpm`/`.msi`, tooltip icon khay, thông báo xin quyền macOS (`InfoPlist.strings`), README Việt + Anh |
| **Không dịch** | Log debug giữ tiếng Anh; tên model và thương hiệu giữ nguyên |

### 3.3 Kiểm soát chất lượng

- Test tự động báo chuỗi thiếu bản dịch hoặc key thừa.
- Chuỗi mới luôn viết tiếng Việt và thêm bản tiếng Anh ngay lúc đó.
- Người dùng duyệt thuật ngữ, ví dụ "luồng" ↔ "stream", "thiết bị phát" ↔ "output device".
- Kiểm tra bố cục với tiếng Anh. Chỗ dễ vỡ: tab Cài đặt rộng cố định 150px, nút chọn thiết bị giới hạn 120px.

---

## 4. Thứ tự triển khai

| Giai đoạn | Nội dung | Ước lượng thô |
|---|---|---|
| 0 | Tách interface theo nền tảng (`AudioBackend`, `StreamCapture`, `MediaInfo`); bỏ phụ thuộc X11, zenity, fc-list, xdg-open; tray sang `tray-icon` — **xong** (PR #1, #2, #9: giao diện ẩn tính năng theo `Caps`) | 1 tuần |
| 0.5 | **Đa ngôn ngữ**: hạ tầng `@tr` / `t!()`, chuyển khoảng 330 chuỗi, chọn ngôn ngữ, bản tiếng Anh, kiểm tra bố cục — **xong** (PR #3, #5; `scripts/i18n.py check`) | 4–5 ngày |
| 1 | Linux nhiều distro: glibc 2.28, AppImage, `.rpm`; script build tay cho từng nền tảng — **xong** (PR #7: `build-portable.sh`, `docker/Dockerfile.portable`) | 3–4 ngày |
| 2 | **AI API**: interface, 4 adapter, tab cài đặt, keychain, dịch phụ đề bằng LLM (streaming) — **xong** (PR #6) | 1–1,5 tuần |
| 3 | AI nhận dạng giọng nói: theo câu, rồi realtime — **xong**: theo câu (VAD + `/audio/transcriptions`, PR #6); realtime qua WebSocket cho **OpenAI Realtime** (`crates/ai/src/realtime.rs`, engine `ApiRealtime` / model ảo `ai-realtime`, mục 2.5). *Chưa thử với OpenAI thật* (chỉ test với máy chủ giả); Gemini Live **chưa làm** | 1 tuần |
| 3.5 | AI tóm tắt: nhận diện loại nội dung, checklist / việc cần làm, yêu cầu tự do, lưu `.md` — **xong** (PR #6) | 1 tuần |
| 4 | **Windows**: backend WASAPI, process loopback, SMTC, trình cài đặt (NSIS) — **đã viết code** (PR #8); phát ra nhiều thiết bị (thu lại + phát lại, đỗ bản gốc vào VB-Cable nếu có) — **đã viết code** (nhánh `feat/windows-multidevice`); *chờ kiểm tra trên máy Windows (mục 1.5)* | 1,5–2 tuần |
| 5 | **macOS** (trên máy Mac): backend CoreAudio + Process Tap, `.app`/`.dmg`, quyền ghi âm, ký ad-hoc — **đã build và chạy trên máy Mac thật** (PR #10, #20–#23; mục 6.0), bản universal build được; chưa chạy thử trên Mac Intel | 2 tuần |

Lý do sắp xếp:

- Làm đa ngôn ngữ ngay sau giai đoạn 0, để tab AI API và giao diện Windows/macOS dùng `@tr` / `t!()` từ đầu, không phải sửa hai lần.
- AI API làm trước Windows/macOS vì không phụ thuộc nền tảng và dùng được ngay trên Linux.

---

## 5. Quyết định (2026-12-09)

| # | Câu hỏi | Quyết định |
|---|---|---|
| 1 | macOS | Hỗ trợ **macOS 14.2+** (Core Audio Tap). Dự án được đưa lên máy Mac và chạy/build trực tiếp trên đó |
| 2 | Ký số (Apple Developer ID, chứng chỉ Windows) | **Không mua**. Người dùng sẽ thấy cảnh báo: macOS phải chuột phải → Mở (hoặc bỏ thuộc tính quarantine), Windows SmartScreen chọn "Vẫn chạy". Trên máy Mac tự build thì app tự ký ad-hoc nên chạy bình thường |
| 3 | Phát ra nhiều thiết bị trên Windows/macOS | **Làm ở chế độ người dùng**: chọn 1 thiết bị thì chuyển thẳng, không trễ; chọn từ 2 thiết bị thì tắt bản gốc, Switch Sound tự phát cả hai bản cho khớp nhau (cả âm thanh chậm khoảng 20–50 ms). Không viết driver; hỗ trợ tuỳ chọn VB-Cable / Voicemeeter nếu máy đã cài (mục 1.2) |
| 4 | Thứ tự phần AI | Làm cả 3: **dịch phụ đề → nhận dạng giọng nói qua API → tóm tắt** (checklist, việc cần làm, đề xuất theo nội dung hoặc theo yêu cầu người dùng; mục 2.4) |
| 5 | Cách build | **Build tay trên từng máy** (Linux: Docker; Windows: máy Windows; macOS: máy Mac). Không dùng GitHub Actions |
| 6 | Lệnh dòng lệnh `switch-sound` | **Dịch theo ngôn ngữ như app** |

Đã quyết định trước đó:

- Ngôn ngữ gốc là **tiếng Việt**, ưu tiên tiếng Việt; tiếng Anh là bản dịch.

---

## 6. Trạng thái giai đoạn 5 (macOS)

> Cập nhật 2026-12-09. Đã build và chạy trên máy Mac thật (Mac mini Apple Silicon, macOS 26.6.2).

### 6.0 Kết quả trên máy thật

| Hạng mục | Kết quả |
|---|---|
| `./build-macos.sh --arch arm64` | Qua, không cảnh báo: `Switch Sound.app` + `.dmg` 25 MB, ký ad-hoc hợp lệ. Lần đầu lỗi link `___isPlatformVersionAtLeast` (ggml-metal) → thêm `libclang_rt.osx` trong `crates/whisper-engine/build.rs` (PR #20) |
| `./build-macos.sh` (universal) | Qua (cần Rosetta 2; phần x86_64 mất khoảng 8 phút): `.dmg` 55 MB, `lipo` báo `x86_64 arm64`, chữ ký hợp lệ; app universal chạy được trên máy Apple Silicon |
| Unit test trên Mac | 110 test qua (`ai` 40, `core` 42, `caption` 14, `app` 14) |
| Giao diện | Cửa sổ chính, icon thanh menu, popup khay, các trang và tab Cài đặt hiển thị đúng; Bộ xử lý báo "Apple · Metal" |
| Thiết bị | `list` đúng thiết bị thật (HDMI + loa máy); đổi thiết bị mặc định bằng CLI |
| Chuyển ứng dụng | Chrome → loa máy: người dùng nghe xác nhận loa máy có tiếng, HDMI im; ra 2 thiết bị (`hdmi+loa`) tạo được route; 10 lần lặp không rò rỉ (RSS, luồng, fd), không crash report |
| Phụ đề | Process tap + Whisper small (Metal): ra chữ tiếng Việt từ Chrome; lịch sử lưu 67 câu vào `history.db` |
| Âm lượng / tắt tiếng từng ứng dụng | Thêm mới (PR #23, `docs/ke-hoach-am-luong-macos.md`): người dùng thử trực tiếp và xác nhận dùng được |
| Thanh âm lượng thiết bị HDMI | Làm mờ (thiết bị không có điều khiển âm lượng) |

Chưa làm / chưa thử: chạy trên máy Mac Intel; nhớ âm lượng từng ứng dụng qua các lần mở (đã viết code, PR #25, chưa thử
trên máy Mac); `list` từ tiến trình khác
không thấy route do `move` đang giữ; Chrome gộp mọi tab thành một luồng (giới hạn của process tap theo tiến trình).

### 6.1 Đã làm

| Phần | File | Ghi chú |
|---|---|---|
| Backend Core Audio | `crates/core/src/backend/coreaudio.rs` | Thiết bị phát (`kAudioHardwarePropertyDevices`, chỉ thiết bị có luồng ra), tên, UID (`Device::name` = UID, ổn định cho quy tắc), mặc định (đọc / đặt), âm lượng / tắt tiếng (phần tử chính, không có thì kênh 1–2), loại thiết bị theo transport type, "Tai nghe dây" cho thiết bị gắn trong. Luồng = tiến trình đang phát (`kAudioHardwarePropertyProcessObjectList`, PID, bundle id, tên `.app` ngoài cùng — gộp Helper của Chrome / Electron) |
| Chuyển ứng dụng / nhiều thiết bị | `crates/core/src/backend/coreaudio_route.rs` | `CATapDescription` "muted when tapped" + aggregate device riêng tư (tap + các thiết bị đích, thiết bị đầu làm đồng hồ, các thiết bị sau bật drift compensation) + IOProc chép tap ra từng thiết bị. Chỉ bật luồng vào của tap (`kAudioDevicePropertyIOProcStreamUsage`) để không mở micro của tai nghe. Nhiều thiết bị: backend giả lập `module-combine-sink` thành "thiết bị gộp" ảo, nên `routing.rs` / `engine.rs` dùng chung với Linux. Route dùng chung trong tiến trình; backend cuối cùng đóng thì gỡ hết (dừng IOProc → huỷ aggregate → huỷ tap) |
| Sự kiện | `coreaudio.rs` | Listener của đối tượng hệ thống (thiết bị, mặc định, danh sách tiến trình) + dò mỗi giây (tiến trình bắt đầu / ngừng phát không có listener chung) |
| Phần thuần + test | `crates/core/src/backend/coreaudio_util.rs` | Đổi âm lượng, phân loại, tên app, đọc tham số combo, chép buffer (stereo / mono / nhiều kênh / non-interleaved), downmix, hạ tần số 16 kHz. Test chạy trên Linux |
| Thu âm cho phụ đề | `crates/caption/src/capture/coreaudio.rs` | Tap không tắt tiếng + aggregate + IOProc (`TapCapture` trong core), trộn mono, hạ về 16 kHz, báo `SOURCE_GONE` khi tiến trình thoát |
| Whisper / dịch | `crates/whisper-engine/Cargo.toml`, `crates/translate/Cargo.toml`, `crates/caption/src/gpu.rs` | Whisper feature `metal` trên macOS (Vulkan trên nơi khác); trang Cài đặt hiện "Apple · Metal". CTranslate2: `ruy` + `accelerate` |
| Icon thanh menu | `crates/app/src/tray_macos.rs` | crate `tray-icon`: chuột trái mở / ẩn cửa sổ, chuột phải mở popup chuyển nhanh. `window_kind.rs` giữ nhánh macOS (luôn nằm trên) |
| Tên bài / ảnh bìa | `crates/app/src/media.rs` | Không làm: Now Playing chỉ có qua `MediaRemote.framework` (không công khai, macOS 15.4+ chặn app bên thứ ba) và không gắn với tiến trình |
| CLI | `crates/cli/src/main.rs` | `move` / `default --move-all` trên macOS giữ chạy tới Ctrl+C (route sống theo tiến trình) |
| Đóng gói | `build-macos.sh`, README "Build trên macOS" | arm64 + x86_64 → `lipo` → `Switch Sound.app` (Info.plist, `NSAudioCaptureUsageDescription` vi / en qua `InfoPlist.strings`, icon `.icns`) → ký ad-hoc → `.dmg` |

Kiểm tra được trên Linux: `cargo check -p switch-sound-core -p switch-sound-cli --target aarch64-apple-darwin --target x86_64-apple-darwin` (trong Docker) qua, cùng test của phần thuần.

### 6.2 Còn phải làm / kiểm tra trên máy Mac

- Build thật bằng `./build-macos.sh` (C++: sherpa-onnx, whisper.cpp + Metal, CTranslate2 + Accelerate; Slint / winit; `tray-icon`).
  Bản x86_64 trên Apple Silicon build bằng toolchain Rust x86_64 qua Rosetta vì build script của `ct2rs-sys` dò kiến trúc của máy build.
- Thứ tự luồng vào trong aggregate: code giả định luồng của tap đứng **sau** luồng vào của các thiết bị con. Nếu sai, tiếng phát ra sẽ im lặng → đổi `tap_index` trong `coreaudio_route.rs`.
- Tai nghe Bluetooth có micro (AirPods): xác nhận không hiện chỉ báo micro và không tụt chất lượng khi chuyển app sang (nhờ tắt luồng vào bằng `IOProcStreamUsage`).
- Độ trễ thực tế khi chuyển một app (mục tiêu < 45 ms) và khi phát ra hai thiết bị.
- Quyền "Ghi âm thanh hệ thống": hộp thoại hiện đúng câu tiếng Việt / tiếng Anh; ký ad-hoc nên build lại phải cấp lại quyền.
- Icon thanh menu: vị trí popup chuyển nhanh dưới thanh menu trên màn hình Retina và nhiều màn hình.
- Chưa có: âm lượng riêng từng app (làm được bằng hệ số trong IOProc cho app đang được chuyển, chưa nối vào giao diện), dịch các chuỗi "Vulkan" trong giao diện Slint thành "Metal" khi chạy trên Mac.
