//! Chuyển âm thanh thu được về f32 mono 16 kHz khi hệ điều hành không tự chuyển
//! (Windows: định dạng dự phòng của process loopback). Thuần Rust, có test chạy trên Linux.

/// Kiểu mẫu của dữ liệu thô.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    F32,
    I16,
}

/// Dữ liệu xen kẽ nhiều kênh (little-endian) -> mono (trung bình các kênh), nối vào `out`.
pub fn to_mono(bytes: &[u8], channels: u16, format: SampleFormat, out: &mut Vec<f32>) {
    let ch = channels.max(1) as usize;
    let width = match format {
        SampleFormat::F32 => 4,
        SampleFormat::I16 => 2,
    };
    let sample = |b: &[u8]| -> f32 {
        match format {
            SampleFormat::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            SampleFormat::I16 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
        }
    };
    for frame in bytes.chunks_exact(width * ch) {
        let sum: f32 = frame.chunks_exact(width).map(sample).sum();
        out.push(sum / ch as f32);
    }
}

/// Đổi tần số lấy mẫu bằng nội suy tuyến tính, xử lý từng khối liên tục (giữ mẫu cuối của
/// khối trước). Khi giảm tần số, lấy trung bình các mẫu trong mỗi bước trước để bớt méo
/// (đủ cho nhận dạng giọng nói, không dùng cho nghe nhạc).
pub struct Resampler {
    /// Số mẫu vào cho mỗi mẫu ra.
    step: f64,
    /// Vị trí mẫu ra kế tiếp, tính theo chỉ số mẫu vào của khối hiện tại (-1 = mẫu cuối khối trước).
    pos: f64,
    prev: f32,
    /// Độ rộng cửa sổ lấy trung bình (1 = không lọc).
    taps: usize,
    history: Vec<f32>,
}

impl Resampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let step = in_rate.max(1) as f64 / out_rate.max(1) as f64;
        let taps = if step > 1.0 { step.round() as usize } else { 1 };
        Self { step, pos: 0.0, prev: 0.0, taps: taps.max(1), history: Vec::new() }
    }

    /// Lọc trung bình trượt `taps` mẫu (giữ lịch sử giữa các khối).
    fn smooth(&mut self, input: &[f32]) -> Vec<f32> {
        if self.taps <= 1 {
            return input.to_vec();
        }
        let mut out = Vec::with_capacity(input.len());
        for &x in input {
            self.history.push(x);
            if self.history.len() > self.taps {
                self.history.remove(0);
            }
            out.push(self.history.iter().sum::<f32>() / self.history.len() as f32);
        }
        out
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if self.step == 1.0 {
            out.extend_from_slice(input);
            return;
        }
        let x = self.smooth(input);
        let n = x.len();
        let at = |i: isize, prev: f32| if i < 0 { prev } else { x[i as usize] };
        let last = (n - 1) as f64;
        while self.pos <= last {
            let i0 = self.pos.floor();
            let frac = (self.pos - i0) as f32;
            let a = at(i0 as isize, self.prev);
            let v = if frac == 0.0 { a } else { a + (at(i0 as isize + 1, self.prev) - a) * frac };
            out.push(v);
            self.pos += self.step;
        }
        self.pos -= n as f64;
        self.prev = x[n - 1];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmixes_stereo_i16_and_f32() {
        let mut out = Vec::new();
        let bytes: Vec<u8> = [16384i16, 0, -32768, -32768].iter().flat_map(|s| s.to_le_bytes()).collect();
        to_mono(&bytes, 2, SampleFormat::I16, &mut out);
        assert_eq!(out, vec![0.25, -1.0]);
        out.clear();
        let bytes: Vec<u8> = [0.5f32, 1.0, 0.0, 0.0].iter().flat_map(|s| s.to_le_bytes()).collect();
        to_mono(&bytes, 2, SampleFormat::F32, &mut out);
        assert_eq!(out, vec![0.75, 0.0]);
    }

    #[test]
    fn resample_length_matches_ratio_across_chunks() {
        let mut r = Resampler::new(48_000, 16_000);
        let mut out = Vec::new();
        for _ in 0..10 {
            r.process(&vec![0.5; 4_800], &mut out);
        }
        // 1 giây vào -> 16000 mẫu ra (sai số 1 mẫu ở biên).
        assert!((out.len() as i64 - 16_000).abs() <= 1, "{}", out.len());
        // Tín hiệu hằng giữ nguyên giá trị (sau vài mẫu đầu của bộ lọc).
        assert!(out[10..].iter().all(|v| (v - 0.5).abs() < 1e-6));
    }

    #[test]
    fn resample_44100_and_identity() {
        let mut r = Resampler::new(44_100, 16_000);
        let mut out = Vec::new();
        for _ in 0..4 {
            r.process(&vec![0.0; 11_025], &mut out);
        }
        assert!((out.len() as i64 - 16_000).abs() <= 1, "{}", out.len());
        let mut id = Resampler::new(16_000, 16_000);
        let mut o = Vec::new();
        id.process(&[1.0, 2.0], &mut o);
        assert_eq!(o, vec![1.0, 2.0]);
    }
}
