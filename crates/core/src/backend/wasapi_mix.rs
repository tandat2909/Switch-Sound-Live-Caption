//! Phần thuần của "phát một ứng dụng ra nhiều thiết bị" trên Windows (xem `wasapi_route.rs`):
//! đổi định dạng mẫu, bộ đệm chống giật (jitter buffer) có bù lệch đồng hồ, chọn thiết bị
//! "đỗ" bản gốc. Không gọi Windows API nên test chạy được trên Linux.
//!
//! Đường đi của âm thanh: process loopback (thu ứng dụng, định dạng của bản thu) ->
//! [`decode_stereo`] (f32 stereo) -> một [`Jitter`] cho mỗi thiết bị phát -> [`encode`] theo
//! định dạng của thiết bị -> `IAudioRenderClient`.

use std::collections::VecDeque;

use super::coreaudio_util::write_buffer;

/// Định dạng một mẫu PCM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    F32,
    I16,
    /// Số nguyên 32 bit (kể cả 24 bit trong khung 32 bit, căn trái).
    I32,
}

impl SampleFormat {
    pub fn bytes(self) -> usize {
        match self {
            SampleFormat::F32 | SampleFormat::I32 => 4,
            SampleFormat::I16 => 2,
        }
    }
}

/// `WAVE_FORMAT_PCM`, `WAVE_FORMAT_IEEE_FLOAT`, `WAVE_FORMAT_EXTENSIBLE` (mmreg.h).
pub const WAVE_FORMAT_PCM: u16 = 1;
pub const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
pub const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// Định dạng mẫu của một `WAVEFORMATEX`.
///
/// `sub_tag`: với `WAVE_FORMAT_EXTENSIBLE`, phần `Data1` của `SubFormat`
/// (`KSDATAFORMAT_SUBTYPE_PCM` = 1, `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT` = 3).
/// Định dạng không hỗ trợ (24 bit đóng gói 3 byte, 8 bit, nén...) trả về `None`.
pub fn sample_format(tag: u16, bits: u16, sub_tag: Option<u16>) -> Option<SampleFormat> {
    let tag = if tag == WAVE_FORMAT_EXTENSIBLE { sub_tag? } else { tag };
    match (tag, bits) {
        (WAVE_FORMAT_IEEE_FLOAT, 32) => Some(SampleFormat::F32),
        (WAVE_FORMAT_PCM, 16) => Some(SampleFormat::I16),
        (WAVE_FORMAT_PCM, 32) => Some(SampleFormat::I32),
        _ => None,
    }
}

fn read_sample(b: &[u8], fmt: SampleFormat) -> f32 {
    match fmt {
        SampleFormat::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        SampleFormat::I16 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
        SampleFormat::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
    }
}

fn write_sample(v: f32, fmt: SampleFormat, out: &mut [u8]) {
    let v = if v.is_finite() { v } else { 0.0 };
    match fmt {
        SampleFormat::F32 => out[..4].copy_from_slice(&v.to_le_bytes()),
        SampleFormat::I16 => {
            let s = (v.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            out[..2].copy_from_slice(&s.to_le_bytes());
        }
        SampleFormat::I32 => {
            let s = (v.clamp(-1.0, 1.0) as f64 * 2_147_483_647.0).round() as i32;
            out[..4].copy_from_slice(&s.to_le_bytes());
        }
    }
}

/// Giải mã `bytes` (interleaved, `channels` kênh) thành f32 stereo, nối vào `out`.
/// Mono: hai kênh cùng tín hiệu; nhiều hơn 2 kênh: lấy trái / phải trước (kênh 0, 1).
pub fn decode_stereo(bytes: &[u8], channels: usize, fmt: SampleFormat, out: &mut Vec<f32>) {
    if channels == 0 {
        return;
    }
    let frame = channels * fmt.bytes();
    out.reserve(bytes.len() / frame * 2);
    for f in bytes.chunks_exact(frame) {
        let l = read_sample(f, fmt);
        let r = if channels > 1 { read_sample(&f[fmt.bytes()..], fmt) } else { l };
        out.push(l);
        out.push(r);
    }
}

/// Ghi f32 stereo ra buffer của thiết bị (`out_ch` kênh, định dạng `fmt`).
/// Kênh 0, 1 nhận trái / phải, thiết bị mono nhận trung bình, các kênh còn lại im lặng.
/// `scratch` để khỏi cấp phát mỗi lần. Phần `dst` thừa được xoá về 0.
pub fn encode(stereo: &[f32], out_ch: usize, fmt: SampleFormat, scratch: &mut Vec<f32>, dst: &mut [u8]) {
    if out_ch == 0 {
        return;
    }
    let frames = (stereo.len() / 2).min(dst.len() / (out_ch * fmt.bytes()));
    scratch.clear();
    scratch.resize(frames * out_ch, 0.0);
    write_buffer(&stereo[..frames * 2], 2, scratch, out_ch, 0, out_ch, 1.0);
    let n = fmt.bytes();
    for (i, &v) in scratch.iter().enumerate() {
        write_sample(v, fmt, &mut dst[i * n..(i + 1) * n]);
    }
    dst[frames * out_ch * n..].fill(0);
}

// ---------------------------------------------------------------------------
// Bộ đệm chống giật + bù lệch đồng hồ
// ---------------------------------------------------------------------------

/// Hệ số làm mượt mức đầy của bộ đệm (mỗi lần lấy, khoảng 10 ms một lần: hằng thời gian ~0,5 s).
const EMA_ALPHA: f64 = 0.02;
/// Độ lệch tốc độ đọc trên mỗi đơn vị sai số tương đối của mức đầy.
const DRIFT_GAIN: f64 = 0.005;
/// Lệch tốc độ đọc tối đa (0,5% ≈ 8,6 cent: không nghe ra; lệch đồng hồ thật cỡ 0,01–0,02%).
const MAX_CORRECTION: f64 = 0.005;

/// Thống kê của một bộ đệm (để ghi log khi gỡ lỗi).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JitterStats {
    /// Số lần cạn (thiết bị phát cần mà chưa có dữ liệu).
    pub underruns: u64,
    /// Số frame đã bỏ vì bộ đệm quá đầy.
    pub dropped: u64,
}

/// Bộ đệm giữa bản thu (đồng hồ của thiết bị nguồn) và một thiết bị phát (đồng hồ riêng).
///
/// - Giữ khoảng `target` frame trong bộ đệm (đo ngay trước mỗi lần lấy). Lúc bắt đầu, hoặc sau khi cạn, chờ đủ `target`
///   rồi mới phát (trong lúc chờ phát im lặng).
/// - Bù lệch đồng hồ bằng resample thích ứng (nội suy tuyến tính): bộ đệm đầy hơn `target` thì
///   đọc nhanh hơn một chút, vơi hơn thì đọc chậm hơn, tối đa ±[`MAX_CORRECTION`].
/// - Quá `max` frame (VD: thiết bị phát bị treo một lúc): bỏ phần cũ nhất, còn `target`.
/// - Tần số lấy mẫu vào / ra khác nhau cũng được (tỉ lệ cơ bản `in_rate / out_rate`), nhưng nội
///   suy tuyến tính chỉ hợp cho tỉ lệ gần 1: khi có thể, để Windows tự chuyển (`AUTOCONVERTPCM`).
#[derive(Debug, Clone)]
pub struct Jitter {
    buf: VecDeque<[f32; 2]>,
    /// Vị trí đọc (frame, có phần lẻ) tính từ đầu `buf`.
    pos: f64,
    base_step: f64,
    target: usize,
    max: usize,
    priming: bool,
    ema: f64,
    correction: f64,
    pub stats: JitterStats,
}

impl Jitter {
    /// `target_ms`: độ trễ đệm mong muốn; `max_ms`: quá mức này thì bỏ bớt (tính theo `in_rate`).
    pub fn new(in_rate: u32, out_rate: u32, target_ms: u32, max_ms: u32) -> Self {
        let frames = |ms: u32| (in_rate as u64 * ms as u64 / 1000).max(1) as usize;
        let target = frames(target_ms);
        let max = frames(max_ms).max(target * 2);
        let base_step = if in_rate > 0 && out_rate > 0 { in_rate as f64 / out_rate as f64 } else { 1.0 };
        Self {
            buf: VecDeque::with_capacity(max + 1),
            pos: 0.0,
            base_step,
            target,
            max,
            priming: true,
            ema: 0.0,
            correction: 0.0,
            stats: JitterStats::default(),
        }
    }

    /// Số frame đang chờ phát.
    pub fn fill(&self) -> usize {
        self.buf.len()
    }

    pub fn target(&self) -> usize {
        self.target
    }

    /// Đang chờ đủ dữ liệu (chưa phát).
    pub fn priming(&self) -> bool {
        self.priming
    }

    /// Độ lệch tốc độ đọc hiện tại (VD: 0.001 = đọc nhanh hơn 0,1%).
    pub fn correction(&self) -> f64 {
        self.correction
    }

    /// Thêm âm thanh thu được (f32 stereo interleaved).
    pub fn push(&mut self, stereo: &[f32]) {
        self.buf.extend(stereo.chunks_exact(2).map(|f| [f[0], f[1]]));
        if self.buf.len() > self.max {
            let drop = self.buf.len() - self.target;
            self.buf.drain(..drop);
            self.stats.dropped += drop as u64;
            self.ema = self.buf.len() as f64;
        }
    }

    /// Lấy đúng `frames` frame (f32 stereo) cho thiết bị phát, nối vào `out`.
    /// Thiếu dữ liệu thì phần còn lại là im lặng.
    pub fn pull(&mut self, frames: usize, out: &mut Vec<f32>) {
        out.reserve(frames * 2);
        if self.priming {
            if self.buf.len() < self.target {
                out.extend(std::iter::repeat_n(0.0, frames * 2));
                return;
            }
            self.priming = false;
            self.ema = self.buf.len() as f64;
        }

        self.ema += EMA_ALPHA * (self.buf.len() as f64 - self.ema);
        let err = (self.ema - self.target as f64) / self.target as f64;
        self.correction = (DRIFT_GAIN * err).clamp(-MAX_CORRECTION, MAX_CORRECTION);
        let step = self.base_step * (1.0 + self.correction);

        let mut done = 0;
        while done < frames {
            let i = self.pos as usize;
            if i + 1 >= self.buf.len() {
                self.stats.underruns += 1;
                self.priming = true;
                break;
            }
            let frac = (self.pos - i as f64) as f32;
            let (a, b) = (self.buf[i], self.buf[i + 1]);
            out.push(a[0] + (b[0] - a[0]) * frac);
            out.push(a[1] + (b[1] - a[1]) * frac);
            self.pos += step;
            done += 1;
        }
        out.extend(std::iter::repeat_n(0.0, (frames - done) * 2));

        let used = (self.pos as usize).min(self.buf.len());
        self.buf.drain(..used);
        self.pos -= used as f64;
    }
}

// ---------------------------------------------------------------------------
// Chọn nơi "đỗ" bản gốc
// ---------------------------------------------------------------------------

/// Thông tin một endpoint phát, đủ để chọn nơi đỗ bản gốc.
#[derive(Debug, Clone, Copy)]
pub struct EndpointInfo<'a> {
    pub id: &'a str,
    pub friendly: &'a str,
}

/// Endpoint "CABLE Input" của VB-Audio Virtual Cable (cả bản A/B, Hi-Fi Cable).
/// Âm thanh phát vào đây chỉ sang thiết bị thu "CABLE Output", không ra loa.
pub fn is_virtual_cable(friendly: &str) -> bool {
    let n = friendly.to_ascii_lowercase();
    !is_voicemeeter(friendly) && (n.contains("vb-audio") || n.starts_with("cable") || n.contains("hi-fi cable"))
}

/// Endpoint của Voicemeeter (VAIO / AUX / VAIO3). Không tự dùng làm nơi đỗ: Voicemeeter
/// thường trộn đầu vào này ra loa thật (bus A1), nên bản gốc vẫn nghe thấy.
pub fn is_voicemeeter(friendly: &str) -> bool {
    friendly.to_ascii_lowercase().contains("voicemeeter")
}

/// Chọn endpoint để đỗ bản gốc của ứng dụng khi phát ra nhiều thiết bị.
///
/// - `prefer`: chuỗi người dùng chỉ định (biến môi trường `SWITCH_SOUND_PARK_DEVICE`): id
///   endpoint, hoặc một phần tên hiển thị (không phân biệt hoa thường). Dùng cho Voicemeeter
///   (khi đã tắt đường từ đầu vào đó ra loa) hoặc một thiết bị không dùng đến.
/// - Không chỉ định: VB-Cable đầu tiên.
///
/// Không bao giờ chọn một thiết bị trong `targets`.
pub fn pick_park<'a>(endpoints: &[EndpointInfo<'a>], targets: &[String], prefer: Option<&str>) -> Option<&'a str> {
    let free = |e: &&EndpointInfo| !targets.iter().any(|t| t == e.id);
    if let Some(p) = prefer.map(str::trim).filter(|p| !p.is_empty()) {
        let p_low = p.to_ascii_lowercase();
        return endpoints
            .iter()
            .filter(free)
            .find(|e| e.id == p || e.friendly.to_ascii_lowercase().contains(&p_low))
            .map(|e| e.id);
    }
    endpoints.iter().filter(free).find(|e| is_virtual_cable(e.friendly)).map(|e| e.id)
}

/// Cách phát một ứng dụng ra nhiều thiết bị.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePlan {
    /// Endpoint ứng dụng tự phát ra (đặt bằng API thiết bị riêng cho từng ứng dụng).
    pub direct: String,
    /// Các endpoint Switch Sound phát bản sao.
    pub copies: Vec<String>,
    /// `direct` là nơi đỗ (không nghe thấy): mọi thiết bị chọn đều nhận bản sao, khớp nhau.
    pub parked: bool,
}

/// Lập kế hoạch cho tập thiết bị `targets` (ít nhất 2).
///
/// - Có nơi đỗ: bản gốc vào nơi đỗ, mọi thiết bị đích nhận bản sao (cùng đường, cùng độ trễ).
/// - Không có: bản gốc phát thẳng ra thiết bị đầu tiên, các thiết bị còn lại nhận bản sao
///   (chậm hơn 20–50 ms so với thiết bị đầu: nghe hơi vọng nếu cùng phòng).
pub fn plan_route(targets: &[String], park: Option<&str>) -> Option<RoutePlan> {
    let first = targets.first()?;
    Some(match park {
        Some(p) => RoutePlan { direct: p.to_string(), copies: targets.to_vec(), parked: true },
        None => RoutePlan { direct: first.clone(), copies: targets[1..].to_vec(), parked: false },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize, start: usize) -> Vec<f32> {
        (start..start + n).flat_map(|i| [i as f32, -(i as f32)]).collect()
    }

    #[test]
    fn classifies_wave_formats() {
        assert_eq!(sample_format(WAVE_FORMAT_IEEE_FLOAT, 32, None), Some(SampleFormat::F32));
        assert_eq!(sample_format(WAVE_FORMAT_PCM, 16, None), Some(SampleFormat::I16));
        assert_eq!(sample_format(WAVE_FORMAT_EXTENSIBLE, 32, Some(WAVE_FORMAT_IEEE_FLOAT)), Some(SampleFormat::F32));
        assert_eq!(sample_format(WAVE_FORMAT_EXTENSIBLE, 32, Some(WAVE_FORMAT_PCM)), Some(SampleFormat::I32));
        assert_eq!(sample_format(WAVE_FORMAT_EXTENSIBLE, 24, Some(WAVE_FORMAT_PCM)), None);
        assert_eq!(sample_format(WAVE_FORMAT_EXTENSIBLE, 32, None), None);
    }

    #[test]
    fn decodes_to_stereo() {
        let mut out = Vec::new();
        let i16s: Vec<u8> = [16384i16, -16384, 32767, 0].iter().flat_map(|s| s.to_le_bytes()).collect();
        decode_stereo(&i16s, 2, SampleFormat::I16, &mut out);
        assert_eq!(out.len(), 4);
        assert!((out[0] - 0.5).abs() < 1e-6 && (out[1] + 0.5).abs() < 1e-6);

        out.clear();
        let mono: Vec<u8> = [0.25f32, 0.75].iter().flat_map(|s| s.to_le_bytes()).collect();
        decode_stereo(&mono, 1, SampleFormat::F32, &mut out);
        assert_eq!(out, vec![0.25, 0.25, 0.75, 0.75]);

        out.clear();
        let six: Vec<u8> = [0.1f32, 0.2, 0.3, 0.4, 0.5, 0.6].iter().flat_map(|s| s.to_le_bytes()).collect();
        decode_stereo(&six, 6, SampleFormat::F32, &mut out);
        assert_eq!(out, vec![0.1, 0.2]);
    }

    #[test]
    fn encodes_to_device_layout() {
        let stereo = [0.5f32, -0.5, 1.5, 0.0];
        let mut scratch = Vec::new();

        // 4 kênh float: kênh 2, 3 im lặng; phần thừa xoá về 0.
        let mut dst = vec![0xAAu8; 3 * 4 * 4];
        encode(&stereo, 4, SampleFormat::F32, &mut scratch, &mut dst);
        let f: Vec<f32> = dst.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        assert_eq!(&f[..8], &[0.5, -0.5, 0.0, 0.0, 1.5, 0.0, 0.0, 0.0]);
        assert!(f[8..].iter().all(|&v| v == 0.0));

        // Mono 16 bit: trung bình, cắt ở ±1.
        let mut dst = vec![0u8; 4];
        encode(&stereo, 1, SampleFormat::I16, &mut scratch, &mut dst);
        assert_eq!(i16::from_le_bytes([dst[0], dst[1]]), 0);
        assert_eq!(i16::from_le_bytes([dst[2], dst[3]]), (0.75f32 * 32767.0).round() as i16);

        let mut dst = vec![0u8; 8];
        encode(&[2.0, -2.0], 2, SampleFormat::I32, &mut scratch, &mut dst);
        assert_eq!(i32::from_le_bytes([dst[0], dst[1], dst[2], dst[3]]), i32::MAX);
        assert_eq!(i32::from_le_bytes([dst[4], dst[5], dst[6], dst[7]]), -i32::MAX);
    }

    #[test]
    fn jitter_waits_for_target_then_passes_through() {
        // 1000 Hz cho dễ tính: target 10 ms = 10 frame.
        let mut j = Jitter::new(1000, 1000, 10, 100);
        let mut out = Vec::new();
        j.push(&ramp(5, 0));
        j.pull(4, &mut out);
        assert_eq!(out, vec![0.0; 8], "chưa đủ target: im lặng, không tiêu dữ liệu");
        assert!(j.priming());
        assert_eq!(j.fill(), 5);

        j.push(&ramp(5, 5));
        out.clear();
        j.pull(4, &mut out);
        assert!(!j.priming());
        // Mức đầy = target: không bù, đọc nguyên mẫu.
        assert_eq!(j.correction(), 0.0);
        assert_eq!(out, ramp(4, 0));
        assert_eq!(j.fill(), 6);
    }

    #[test]
    fn jitter_underrun_pads_silence_and_reprimes() {
        let mut j = Jitter::new(1000, 1000, 4, 100);
        j.push(&ramp(4, 0));
        let mut out = Vec::new();
        j.pull(6, &mut out);
        assert_eq!(out.len(), 12);
        // Giữ lại một frame cuối để nội suy: phát 3 frame, còn lại im lặng.
        assert_eq!(&out[..6], &ramp(3, 0)[..]);
        assert!(out[6..].iter().all(|&v| v == 0.0));
        assert_eq!(j.stats.underruns, 1);
        assert!(j.priming());
    }

    #[test]
    fn jitter_drops_oldest_when_overfull() {
        let mut j = Jitter::new(1000, 1000, 10, 40);
        j.push(&ramp(41, 0));
        assert_eq!(j.fill(), 10);
        assert_eq!(j.stats.dropped, 31);
        let mut out = Vec::new();
        j.pull(1, &mut out);
        assert_eq!(out, ramp(1, 31));
    }

    /// Mô phỏng thiết bị phát chạy nhanh hơn nguồn 0,03% (300 ppm, lệch đồng hồ lớn): bộ đệm
    /// phải giữ quanh mức target, không cạn và không tràn.
    #[test]
    fn jitter_tracks_clock_drift() {
        for (src_hz, dst_hz) in [(48_000.0, 48_014.4), (48_000.0, 47_985.6)] {
            let mut j = Jitter::new(48_000, 48_000, 20, 200);
            let mut out = Vec::new();
            let mut sent = 0usize;
            let mut src_t = 0.0f64;
            let mut dst_t = 0.0f64;
            // 120 giây, mỗi bước 10 ms.
            for step in 0..12_000 {
                let t = (step + 1) as f64 * 0.01;
                let n_in = (t * src_hz) as usize - src_t as usize;
                src_t = t * src_hz;
                j.push(&ramp(n_in, sent));
                sent += n_in;
                // Mức đầy đo ngay trước khi thiết bị phát lấy (bộ điều khiển giữ mức này quanh target).
                if step > 500 {
                    let fill = j.fill() as f64 / j.target() as f64;
                    assert!((0.8..1.25).contains(&fill), "{src_hz}->{dst_hz} bước {step}: mức đầy {fill}");
                }
                let n_out = (t * dst_hz) as usize - dst_t as usize;
                dst_t = t * dst_hz;
                out.clear();
                j.pull(n_out, &mut out);
            }
            assert_eq!(j.stats.underruns, 0, "không cạn sau khi đã đủ target");
            assert_eq!(j.stats.dropped, 0);
            // Tốc độ đọc đã bù đúng chiều.
            assert_eq!(j.correction() > 0.0, dst_hz < src_hz);
        }
    }

    #[test]
    fn jitter_resamples_between_rates() {
        let mut j = Jitter::new(44_100, 48_000, 20, 2000);
        j.push(&vec![0.5; 44_100 * 2]);
        let mut out = Vec::new();
        j.pull(48_000 - 2000, &mut out);
        assert_eq!(out.len(), (48_000 - 2000) * 2);
        assert!(out.iter().all(|&v| (v - 0.5).abs() < 1e-6));
        // Đọc khoảng 44100 * 46000 / 48000 frame nguồn (± phần bù lệch).
        let used = 44_100 - j.fill();
        assert!((42_000..42_700).contains(&used), "{used}");
    }

    const CABLE: &str = "{0.0.0.00000000}.{cccc}";
    const VM: &str = "{0.0.0.00000000}.{vvvv}";
    const SPK: &str = "{0.0.0.00000000}.{ssss}";
    const BT: &str = "{0.0.0.00000000}.{bbbb}";

    fn eps() -> Vec<EndpointInfo<'static>> {
        vec![
            EndpointInfo { id: SPK, friendly: "Speakers (Realtek(R) Audio)" },
            EndpointInfo { id: VM, friendly: "VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)" },
            EndpointInfo { id: CABLE, friendly: "CABLE Input (VB-Audio Virtual Cable)" },
            EndpointInfo { id: BT, friendly: "Headphones (WH-1000XM4)" },
        ]
    }

    #[test]
    fn detects_virtual_devices() {
        assert!(is_virtual_cable("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(is_virtual_cable("CABLE-A Input (VB-Audio Cable A)"));
        assert!(is_virtual_cable("Hi-Fi Cable Input (VB-Audio Hi-Fi Cable)"));
        assert!(!is_virtual_cable("VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)"));
        assert!(is_voicemeeter("VoiceMeeter Aux Input (VB-Audio VoiceMeeter AUX VAIO)"));
        assert!(!is_virtual_cable("Speakers (Realtek(R) Audio)"));
    }

    #[test]
    fn picks_park_endpoint() {
        let targets = vec![SPK.to_string(), BT.to_string()];
        assert_eq!(pick_park(&eps(), &targets, None), Some(CABLE));
        // Không bao giờ đỗ vào chính thiết bị đích.
        let with_cable = vec![SPK.to_string(), CABLE.to_string()];
        assert_eq!(pick_park(&eps(), &with_cable, None), None);
        // Chỉ định Voicemeeter theo tên, hoặc theo id.
        assert_eq!(pick_park(&eps(), &targets, Some("voicemeeter input")), Some(VM));
        assert_eq!(pick_park(&eps(), &targets, Some(VM)), Some(VM));
        // Chỉ định sai / trùng thiết bị đích: không đỗ (không lấy VB-Cable thay).
        assert_eq!(pick_park(&eps(), &targets, Some("realtek")), None);
        assert_eq!(pick_park(&eps(), &targets, Some("  ")), Some(CABLE));
        assert_eq!(pick_park(&eps()[..1], &targets, None), None);
    }

    #[test]
    fn plans_routes() {
        let t = vec![SPK.to_string(), BT.to_string()];
        let p = plan_route(&t, Some(CABLE)).unwrap();
        assert_eq!(p, RoutePlan { direct: CABLE.into(), copies: t.clone(), parked: true });
        let p = plan_route(&t, None).unwrap();
        assert_eq!(p, RoutePlan { direct: SPK.into(), copies: vec![BT.into()], parked: false });
        assert!(plan_route(&[], None).is_none());
    }
}
