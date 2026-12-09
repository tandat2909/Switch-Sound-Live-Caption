# Kế hoạch: âm lượng / tắt tiếng từng ứng dụng trên macOS (dùng `gain` của process tap)

Trạng thái: **đã làm, đã chạy trên máy Mac** (Apple Silicon, macOS 26): người dùng xác nhận dùng được. Kế hoạch viết ngày 2026-12-09, dựa trên commit `bcc4404`.

Quyết định cho các câu hỏi mở: cho tới 150% (kẹp mẫu trong [-1, 1]); có nhớ mức theo ứng dụng trong `config.json` (`Config::app_levels`, app GUI áp lại khi ứng dụng phát lại / khi mở lại);
thanh âm lượng của thiết bị không chỉnh được (HDMI) được làm mờ, chỉ riêng macOS
(`AudioBackend::fixed_volume_devices`, mặc định rỗng nên Linux / Windows không đổi).

## Bối cảnh

- macOS không có API công khai để chỉnh âm lượng của một ứng dụng khác (không có Volume Mixer như Windows).
- Switch Sound đã có bộ điều phối âm thanh: process tap (tắt tiếng bản gốc) + aggregate device + IOProc phát lại
  (`crates/core/src/backend/coreaudio_route.rs`). Âm thanh đi qua bộ này thì app nhân hệ số được.
- Thiết bị không có điều khiển âm lượng phần cứng (VD: HDMI MSI MP243X: không có `volm` / `mute`) thì macOS
  không chỉnh được. Âm lượng phần mềm từng app là cách duy nhất không cần driver.

Các cách đã cân nhắc:

| Cách | Ưu | Nhược | Quyết định |
|---|---|---|---|
| 1. Chỉnh trong chính ứng dụng (AppleScript Spotify/Music, extension Chrome) | Không trễ, Chrome tách được từng tab | Chỉ app có cổng điều khiển | Để sau (extension Chrome) |
| 2. Driver ảo AudioServerPlugIn (kiểu Background Music) | Mọi app, trước khi trộn | Cài driver (admin), đổi thiết bị mặc định, rủi ro cao | Không làm |
| 3. Process tap + `gain` (hạ tầng sẵn có) | Không cài gì, ít rủi ro | Trễ thêm ~10–30 ms khi âm lượng ≠ 100% | **Làm** |

## Hiện trạng code

- `PlayThrough` có sẵn `gain: AtomicU32` và IOProc đã nhân `gain` vào từng mẫu
  (`coreaudio_route.rs:315–339`, `write_buffer(..., gain)` trong `coreaudio_util.rs:138`),
  nhưng `gain` luôn là `1.0` (`coreaudio_route.rs:377`) và không có hàm nào đổi nó.
- `set_stream_volume` / `set_stream_mute` trả về "chưa hỗ trợ" (`coreaudio.rs:408–413`).
- `capabilities()` khai `stream_volume: false`, nên GUI ẩn thanh âm lượng từng app (`PlatformCaps.stream-volume`, `app.slint:2033`).
- `move_stream` chỉ tạo tap khi chuyển ứng dụng sang thiết bị **khác** thiết bị nó tự chọn (`coreaudio.rs:380`):
  ứng dụng ở thiết bị gốc thì không qua bộ điều phối.
- `streams()` trả `volume_percent: 100`, `muted: false` cố định.

## Thay đổi

Chỉ trong `crates/core/src/backend/coreaudio*.rs` (+ CLI, tài liệu). Linux / Windows không đổi.

1. **Lưu mức âm lượng theo từng app**: thêm vào `Registry` danh sách `levels: process → { percent, muted }`,
   tách khỏi route để giữ nguyên khi đổi thiết bị.
2. **`Route`**: thêm `set_gain(f32)` ghi vào `gain` (atomic, không tạo lại tap). `Route::new` nhận `gain` ban đầu.
3. **`set_stream_volume` / `set_stream_mute`**:
   - Đã có route: chỉ đổi `gain`, có hiệu lực ngay.
   - Chưa có route và mức ≠ mặc định: tạo route ra **đúng thiết bị app đang dùng**, kèm `gain`.
   - Về 100% + không tắt tiếng + đang ở thiết bị gốc: gỡ route (phát thẳng lại, hết trễ).
   - Tắt tiếng: `gain = 0`. Trần 150% (`MAX_VOLUME_PERCENT`).
4. **`move_stream`**: chỉ bỏ qua tap khi về thiết bị gốc **và** mức là mặc định. Route mới luôn mang `gain` hiện tại.
5. **`streams()`**: trả `volume_percent` / `muted` thật. **`prune_routes`**: xoá mức của tiến trình đã thoát.
6. **`capabilities()`**: `stream_volume: true` (GUI hiện thanh âm lượng + nút tắt tiếng từng app).
7. **Chất lượng âm thanh**: chuyển `gain` mượt trong mỗi buffer (tránh tiếng "bụp" khi kéo), kẹp mẫu trong
   [-1, 1] khi > 100% (tránh vỡ tiếng).
8. **CLI**: `switch-sound volume` / `mute` trên macOS giữ chạy như `move` (`hold_routes`), vì tap chỉ sống khi
   tiến trình tạo ra nó còn chạy. Cập nhật `--help`.
9. **Tài liệu**: README (mục macOS "Không có: âm lượng riêng từng ứng dụng") và chú thích đầu `coreaudio.rs`.

## Kiểm tra

- Unit test phần thuần (đặt trong `coreaudio_util.rs`, chạy được mọi OS): khi nào cần route, tính `gain`
  từ phần trăm / tắt tiếng, kẹp mẫu, chuyển mượt. `cargo test`.
- `./build-macos.sh --arch arm64`.
- Thực tế (máy Mac):
  - `volume chrome 50`: `list` hiện 50%, Core Audio có 1 tap (`kAudioHardwarePropertyTapList`).
  - Về 100%: tap bị gỡ.
  - `mute chrome on` / `off`.
  - Đổi âm lượng rồi `move` sang thiết bị khác: mức giữ nguyên.
  - GUI: thanh âm lượng từng app hiện ra và hoạt động (chụp màn hình).
  - **Cần người nghe thử** để xác nhận âm lượng thật sự thay đổi.
- Làm trên nhánh riêng, commit, chưa push.

## Đánh đổi / rủi ro

- Âm lượng ≠ 100%: trễ thêm ~10–30 ms (đi qua tap). Về 100% thì hết.
- Thoát Switch Sound: mọi app về 100% (tap bị gỡ). Nhớ âm lượng qua các lần mở app: **chưa làm**, để bước sau nếu cần.
- CLI và GUI cùng chỉnh một app: hai tiến trình cùng tap (vấn đề đã có với `move`), chỉ ghi chú, không sửa lần này.
- Tab Chrome vẫn gộp chung một luồng (giới hạn của Chrome, xem `dist/test-report.md`): âm lượng áp cho cả Chrome.
- Cần quyền "Ghi âm thanh hệ thống" (đã cần cho `move`).

## Câu hỏi còn mở

- Có cho vượt 100% (tới 150%) không, hay giới hạn 100% trên macOS?
- Có nhớ âm lượng từng app sau khi khởi động lại (lưu vào config) không?
- Thiết bị không chỉnh được âm lượng (HDMI): có nên làm mờ thanh âm lượng thiết bị trên trang Thiết bị không
  (hiện vẫn kéo được nhưng báo lỗi)?
