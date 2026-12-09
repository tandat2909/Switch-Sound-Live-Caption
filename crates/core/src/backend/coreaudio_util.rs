//! Phần thuần (không gọi Core Audio) của backend macOS: đổi đơn vị, phân loại thiết bị,
//! tên ứng dụng, chép âm thanh từ tap ra thiết bị, hạ tần số lấy mẫu.
//!
//! Tách riêng để chạy unit test được trên Linux; code gọi Core Audio nằm ở
//! `coreaudio.rs`, `coreaudio_sys.rs`, `coreaudio_route.rs` (chỉ biên dịch trên macOS).

use crate::model::{DeviceKind, Port, PortKind};

/// Tiền tố UID của các aggregate device do Switch Sound tạo (ẩn khỏi danh sách thiết bị).
pub const OWN_UID_PREFIX: &str = "dev.switch-sound.";

/// Index ảo của "thiết bị gộp" (nhiều thiết bị) — tách hẳn khỏi dải AudioObjectID thật
/// (Core Audio cấp số nhỏ, tăng dần).
pub const COMBO_INDEX_BASE: u32 = 0x7000_0000;

// Mã four-char của kAudioDevicePropertyTransportType (AudioHardwareBase.h).
const fn fourcc(s: &[u8; 4]) -> u32 {
    ((s[0] as u32) << 24) | ((s[1] as u32) << 16) | ((s[2] as u32) << 8) | s[3] as u32
}
pub const TRANSPORT_BUILTIN: u32 = fourcc(b"bltn");
pub const TRANSPORT_USB: u32 = fourcc(b"usb ");
pub const TRANSPORT_BLUETOOTH: u32 = fourcc(b"blue");
pub const TRANSPORT_BLUETOOTH_LE: u32 = fourcc(b"blea");
pub const TRANSPORT_HDMI: u32 = fourcc(b"hdmi");
pub const TRANSPORT_DISPLAYPORT: u32 = fourcc(b"dprt");
pub const TRANSPORT_AGGREGATE: u32 = fourcc(b"grup");
/// kAudioDevicePropertyDataSource của loa trong / jack tai nghe (máy Intel).
pub const SOURCE_INTERNAL_SPEAKER: u32 = fourcc(b"ispk");
pub const SOURCE_HEADPHONES: u32 = fourcc(b"hdpn");

/// Âm lượng Core Audio (0.0–1.0) -> phần trăm. macOS không cho vượt 100 %.
pub fn scalar_to_percent(v: f32) -> u32 {
    (v.clamp(0.0, 1.0) * 100.0).round() as u32
}

pub fn percent_to_scalar(p: u32) -> f32 {
    p.min(100) as f32 / 100.0
}

/// Loại thiết bị theo kiểu kết nối (transport type) của Core Audio.
pub fn kind_from_transport(transport: u32) -> DeviceKind {
    match transport {
        TRANSPORT_BLUETOOTH | TRANSPORT_BLUETOOTH_LE => DeviceKind::Bluetooth,
        TRANSPORT_BUILTIN => DeviceKind::Speaker,
        TRANSPORT_USB => DeviceKind::Usb,
        TRANSPORT_HDMI | TRANSPORT_DISPLAYPORT => DeviceKind::Hdmi,
        _ => DeviceKind::Other,
    }
}

/// Cổng đang dùng của thiết bị gắn trong máy, để giao diện hiện "Tai nghe dây".
/// - Máy Intel: một thiết bị, `data_source` = loa trong / tai nghe.
/// - Máy Apple Silicon: jack tai nghe là thiết bị riêng tên "External Headphones" / "Tai nghe ngoài".
///
/// macOS không báo trạng thái cắm từng cổng như PulseAudio, nên `plugged` luôn `None`.
pub fn builtin_port(transport: u32, data_source: Option<u32>, name: &str) -> Option<Port> {
    if transport != TRANSPORT_BUILTIN {
        return None;
    }
    let lname = name.to_lowercase();
    let (id, kind) = match data_source {
        Some(SOURCE_HEADPHONES) => ("hdpn", PortKind::Headphones),
        Some(SOURCE_INTERNAL_SPEAKER) => ("ispk", PortKind::Speaker),
        _ if lname.contains("headphone") || lname.contains("tai nghe") => ("hdpn", PortKind::Headphones),
        _ if lname.contains("speaker") || lname.contains("loa") => ("ispk", PortKind::Speaker),
        _ => return None,
    };
    Some(Port { name: id.into(), description: name.into(), kind, plugged: None })
}

/// Tên ứng dụng từ đường dẫn file chạy: lấy gói `.app` ngoài cùng.
/// VD: `/Applications/Google Chrome.app/Contents/Frameworks/.../Google Chrome Helper.app/...`
/// -> "Google Chrome" (âm thanh của Chrome / Electron phát từ tiến trình Helper).
pub fn app_name_from_path(path: &str) -> Option<String> {
    path.split('/')
        .find_map(|c| c.strip_suffix(".app"))
        .filter(|n| !n.is_empty())
        .map(str::to_string)
}

/// Tên hiển thị của tiến trình đang phát: gói `.app`, rồi tên tiến trình, rồi bundle id.
pub fn app_display_name(path: Option<&str>, proc_name: Option<&str>, bundle_id: Option<&str>) -> String {
    if let Some(n) = path.and_then(app_name_from_path) {
        return n;
    }
    if let Some(n) = proc_name.map(str::trim).filter(|n| !n.is_empty()) {
        return n.to_string();
    }
    bundle_id
        .and_then(|b| b.rsplit('.').next())
        .filter(|n| !n.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// Tham số `module-combine-sink` mà `routing::ensure_combo` gửi tới backend:
/// trên macOS không có module, backend tự giữ "thiết bị gộp" ảo với các thông tin này.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComboArgs {
    pub sink_name: String,
    pub members: Vec<String>,
    pub description: Option<String>,
}

impl ComboArgs {
    pub fn parse(args: &str) -> Option<ComboArgs> {
        let sink_name = args
            .split_whitespace()
            .find_map(|kv| kv.strip_prefix("sink_name="))?
            .trim_matches(|c| c == '"' || c == '\'')
            .to_string();
        let members = crate::routing::parse_slaves(args);
        if sink_name.is_empty() || members.is_empty() {
            return None;
        }
        // sink_properties='device.description="A + B"'
        let description = args.split_once("device.description=").map(|(_, rest)| {
            let rest = rest.trim_start_matches(['"', '\'', '\\']);
            rest.split(['"', '\'']).next().unwrap_or_default().to_string()
        });
        Some(ComboArgs { sink_name, members, description })
    }

    /// Chuỗi tham số tương đương (cho `modules()`).
    pub fn to_args(&self) -> String {
        format!("sink_name={} slaves={}", self.sink_name, self.members.join(","))
    }
}

/// Mức âm lượng phần mềm của một ứng dụng (macOS: nhân hệ số trong bộ phát lại của process tap).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    pub percent: u32,
    pub muted: bool,
}

impl Default for Level {
    fn default() -> Self {
        Level { percent: 100, muted: false }
    }
}

impl Level {
    /// Mức mặc định (100%, không tắt tiếng): không cần đi qua tap.
    pub fn is_default(&self) -> bool {
        *self == Level::default()
    }

    /// Hệ số nhân vào mẫu: tắt tiếng = 0; phần trăm kẹp ở `max_percent`.
    pub fn gain(&self, max_percent: u32) -> f32 {
        if self.muted {
            0.0
        } else {
            self.percent.min(max_percent) as f32 / 100.0
        }
    }
}

/// Ứng dụng có cần đi qua bộ điều phối (tap + phát lại) không: đích khác thiết bị nó tự chọn,
/// hoặc âm lượng / tắt tiếng khác mặc định. Không cần thì phát thẳng (không trễ).
pub fn needs_route(at_natural_device: bool, level: Level) -> bool {
    !at_natural_device || !level.is_default()
}

/// Chép một buffer nguồn (interleaved, `in_ch` kênh) vào một buffer đích của thiết bị phát.
///
/// - `dst` interleaved `out_ch` kênh; `ch_offset` là số kênh của các buffer đứng trước
///   thuộc cùng thiết bị (thiết bị non-interleaved có mỗi buffer một kênh);
///   `dev_channels` tổng số kênh của thiết bị.
/// - Kênh 0, 1 của thiết bị nhận trái / phải; nguồn mono thì cả hai nhận cùng tín hiệu;
///   thiết bị mono nhận trung bình; các kênh còn lại (5.1, 7.1...) để im lặng.
/// - Số frame = phần ngắn hơn của nguồn và đích; phần đích còn lại được xoá về 0.
pub fn write_buffer(
    src: &[f32],
    in_ch: usize,
    dst: &mut [f32],
    out_ch: usize,
    ch_offset: usize,
    dev_channels: usize,
    gain: f32,
) {
    write_buffer_ramp(src, in_ch, dst, out_ch, ch_offset, dev_channels, gain, gain)
}

/// Như [`write_buffer`], hệ số âm lượng đổi đều từ `gain_from` (frame đầu) tới `gain_to` (hết buffer):
/// kéo thanh âm lượng không gây tiếng "bụp". Hệ số > 1 thì mẫu được kẹp trong [-1, 1] để không vỡ tiếng.
#[allow(clippy::too_many_arguments)]
pub fn write_buffer_ramp(
    src: &[f32],
    in_ch: usize,
    dst: &mut [f32],
    out_ch: usize,
    ch_offset: usize,
    dev_channels: usize,
    gain_from: f32,
    gain_to: f32,
) {
    if out_ch == 0 {
        return;
    }
    if in_ch == 0 {
        dst.fill(0.0);
        return;
    }
    let frames = (src.len() / in_ch).min(dst.len() / out_ch);
    let step = if frames > 0 { (gain_to - gain_from) / frames as f32 } else { 0.0 };
    let clip = gain_from > 1.0 || gain_to > 1.0;
    for f in 0..frames {
        let gain = gain_from + step * (f + 1) as f32;
        let s = &src[f * in_ch..(f + 1) * in_ch];
        let d = &mut dst[f * out_ch..(f + 1) * out_ch];
        for (c, out) in d.iter_mut().enumerate() {
            let dev_c = ch_offset + c;
            let v = if dev_channels == 1 {
                s.iter().take(2).sum::<f32>() / s.len().min(2) as f32
            } else if dev_c < 2 {
                s[dev_c.min(in_ch - 1)]
            } else {
                0.0
            };
            let v = v * gain;
            *out = if clip { v.clamp(-1.0, 1.0) } else { v };
        }
    }
    dst[frames * out_ch..].fill(0.0);
}

/// Trộn nhiều kênh interleaved thành mono, nối vào `out`.
pub fn downmix_into(src: &[f32], channels: usize, out: &mut Vec<f32>) {
    if channels <= 1 {
        out.extend_from_slice(src);
        return;
    }
    let inv = 1.0 / channels as f32;
    out.extend(src.chunks_exact(channels).map(|f| f.iter().sum::<f32>() * inv));
}

/// Hạ tần số lấy mẫu kiểu "cộng dồn rồi chia" (box filter): đủ chống răng cưa cho giọng nói,
/// chạy liên tục theo từng đoạn, tỉ lệ không cần nguyên (44.1 kHz -> 16 kHz).
/// Tăng tần số (nguồn < đích) thì lặp lại mẫu.
#[derive(Debug, Clone)]
pub struct Decimator {
    /// Số mẫu vào cho mỗi mẫu ra.
    step: f64,
    pos: f64,
    acc: f32,
    n: u32,
    last: f32,
}

impl Decimator {
    pub fn new(from_hz: f64, to_hz: f64) -> Self {
        let step = if from_hz > 0.0 && to_hz > 0.0 { from_hz / to_hz } else { 1.0 };
        Self { step, pos: 0.0, acc: 0.0, n: 0, last: 0.0 }
    }

    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for &x in input {
            self.acc += x;
            self.n += 1;
            self.pos += 1.0;
            while self.pos >= self.step {
                if self.n > 0 {
                    self.last = self.acc / self.n as f32;
                    self.acc = 0.0;
                    self.n = 0;
                }
                out.push(self.last);
                self.pos -= self.step;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_scalar_roundtrip() {
        for p in [0, 1, 37, 50, 100] {
            assert_eq!(scalar_to_percent(percent_to_scalar(p)), p);
        }
        assert_eq!(percent_to_scalar(150), 1.0);
        assert_eq!(scalar_to_percent(1.7), 100);
        assert_eq!(scalar_to_percent(-0.2), 0);
    }

    #[test]
    fn fourcc_values() {
        assert_eq!(TRANSPORT_BLUETOOTH, 0x626c7565);
        assert_eq!(TRANSPORT_BUILTIN, 0x626c746e);
        assert_eq!(TRANSPORT_USB, 0x75736220);
        assert_eq!(TRANSPORT_AGGREGATE, 0x67727570);
        assert_eq!(SOURCE_HEADPHONES, 0x6864706e);
    }

    #[test]
    fn kinds() {
        assert_eq!(kind_from_transport(TRANSPORT_BLUETOOTH_LE), DeviceKind::Bluetooth);
        assert_eq!(kind_from_transport(TRANSPORT_DISPLAYPORT), DeviceKind::Hdmi);
        assert_eq!(kind_from_transport(TRANSPORT_AGGREGATE), DeviceKind::Other);
    }

    #[test]
    fn builtin_ports() {
        let p = builtin_port(TRANSPORT_BUILTIN, Some(SOURCE_HEADPHONES), "Built-in Output").unwrap();
        assert_eq!(p.kind, PortKind::Headphones);
        let p = builtin_port(TRANSPORT_BUILTIN, None, "External Headphones").unwrap();
        assert_eq!(p.kind, PortKind::Headphones);
        let p = builtin_port(TRANSPORT_BUILTIN, None, "MacBook Pro Speakers").unwrap();
        assert_eq!(p.kind, PortKind::Speaker);
        assert!(builtin_port(TRANSPORT_USB, Some(SOURCE_HEADPHONES), "USB").is_none());
    }

    #[test]
    fn app_names() {
        let chrome = "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/\
                      Versions/1/Helpers/Google Chrome Helper.app/Contents/MacOS/Google Chrome Helper";
        assert_eq!(app_name_from_path(chrome).as_deref(), Some("Google Chrome"));
        assert_eq!(app_name_from_path("/usr/bin/afplay"), None);
        assert_eq!(app_display_name(Some("/usr/bin/afplay"), Some("afplay"), None), "afplay");
        assert_eq!(app_display_name(None, None, Some("com.apple.Music")), "Music");
        assert_eq!(app_display_name(None, Some("  "), None), "");
    }

    #[test]
    fn combo_args_roundtrip() {
        let args = "sink_name=switch_sound_combo_ab slaves=uid-a,uid-b sink_properties='device.description=\"Switch Sound: A + B\"'";
        let c = ComboArgs::parse(args).unwrap();
        assert_eq!(c.sink_name, "switch_sound_combo_ab");
        assert_eq!(c.members, vec!["uid-a", "uid-b"]);
        assert_eq!(c.description.as_deref(), Some("Switch Sound: A + B"));
        assert_eq!(ComboArgs::parse(&c.to_args()).unwrap().members, c.members);
        assert!(ComboArgs::parse("sink_name=x").is_none());
    }

    #[test]
    fn write_stereo_to_stereo_and_multichannel() {
        let src = [0.1, 0.2, 0.3, 0.4]; // 2 frame, L/R
        let mut dst = [9.0; 4];
        write_buffer(&src, 2, &mut dst, 2, 0, 2, 1.0);
        assert_eq!(dst, [0.1, 0.2, 0.3, 0.4]);

        // Thiết bị 4 kênh: kênh 2, 3 im lặng.
        let mut dst = [9.0; 8];
        write_buffer(&src, 2, &mut dst, 4, 0, 4, 0.5);
        assert_eq!(dst, [0.05, 0.1, 0.0, 0.0, 0.15, 0.2, 0.0, 0.0]);

        // Non-interleaved: buffer thứ hai (kênh phải) có ch_offset = 1.
        let mut right = [9.0; 2];
        write_buffer(&src, 2, &mut right, 1, 1, 2, 1.0);
        assert_eq!(right, [0.2, 0.4]);
    }

    #[test]
    fn write_mono_cases() {
        // Nguồn mono -> stereo: cả hai kênh.
        let mut dst = [0.0; 4];
        write_buffer(&[0.5, -0.5], 1, &mut dst, 2, 0, 2, 1.0);
        assert_eq!(dst, [0.5, 0.5, -0.5, -0.5]);
        // Thiết bị mono: trung bình trái/phải.
        let mut dst = [0.0; 2];
        write_buffer(&[0.2, 0.4, 1.0, 0.0], 2, &mut dst, 1, 0, 1, 1.0);
        assert!((dst[0] - 0.3).abs() < 1e-6 && (dst[1] - 0.5).abs() < 1e-6);
        // Đích dài hơn nguồn: phần thừa về 0.
        let mut dst = [9.0; 6];
        write_buffer(&[0.1, 0.2], 2, &mut dst, 2, 0, 2, 1.0);
        assert_eq!(dst, [0.1, 0.2, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn downmix() {
        let mut out = Vec::new();
        downmix_into(&[1.0, 0.0, 0.5, 0.5], 2, &mut out);
        assert_eq!(out, vec![0.5, 0.5]);
        downmix_into(&[0.25], 1, &mut out);
        assert_eq!(out, vec![0.5, 0.5, 0.25]);
    }

    #[test]
    fn decimator_ratios() {
        let mut d = Decimator::new(48_000.0, 16_000.0);
        let mut out = Vec::new();
        for _ in 0..10 {
            d.push(&[1.0; 4_800], &mut out);
        }
        assert_eq!(out.len(), 16_000);
        assert!(out.iter().all(|&v| (v - 1.0).abs() < 1e-6));

        let mut d = Decimator::new(44_100.0, 16_000.0);
        let mut out = Vec::new();
        d.push(&vec![0.0; 44_100], &mut out);
        assert!((out.len() as i64 - 16_000).abs() <= 1, "{}", out.len());

        // Tăng tần số: 8 kHz -> 16 kHz gấp đôi số mẫu.
        let mut d = Decimator::new(8_000.0, 16_000.0);
        let mut out = Vec::new();
        d.push(&[0.5; 100], &mut out);
        assert_eq!(out.len(), 200);
    }

    #[test]
    fn level_gain_and_route_need() {
        assert!(Level::default().is_default());
        assert_eq!(Level { percent: 50, muted: false }.gain(150), 0.5);
        assert_eq!(Level { percent: 80, muted: true }.gain(150), 0.0);
        assert_eq!(Level { percent: 400, muted: false }.gain(150), 1.5);
        // Ở thiết bị gốc + mức mặc định: phát thẳng. Còn lại đều cần tap.
        assert!(!needs_route(true, Level::default()));
        assert!(needs_route(true, Level { percent: 60, muted: false }));
        assert!(needs_route(true, Level { percent: 100, muted: true }));
        assert!(needs_route(false, Level::default()));
    }

    #[test]
    fn ramp_is_smooth_and_clips_above_unity() {
        // 4 frame mono -> mono, đổi từ 0 lên 1: tăng dần, frame cuối đúng bằng đích.
        let mut dst = [9.0f32; 4];
        write_buffer_ramp(&[1.0, 1.0, 1.0, 1.0], 1, &mut dst, 1, 0, 1, 0.0, 1.0);
        assert_eq!(dst, [0.25, 0.5, 0.75, 1.0]);
        // Hệ số 1.5: mẫu lớn bị kẹp ở ±1, mẫu nhỏ vẫn được khuếch đại.
        let mut dst = [0.0f32; 3];
        write_buffer_ramp(&[0.9, -0.9, 0.2], 1, &mut dst, 1, 0, 1, 1.5, 1.5);
        assert_eq!(dst[0], 1.0);
        assert_eq!(dst[1], -1.0);
        assert!((dst[2] - 0.3).abs() < 1e-6);
        // Hệ số cố định <= 1 giống write_buffer.
        let (mut a, mut b) = ([0.0f32; 2], [0.0f32; 2]);
        write_buffer(&[0.4, -0.6], 1, &mut a, 1, 0, 1, 0.5);
        write_buffer_ramp(&[0.4, -0.6], 1, &mut b, 1, 0, 1, 0.5, 0.5);
        assert_eq!(a, b);
    }
}
