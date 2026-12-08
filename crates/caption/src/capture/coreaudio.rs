//! Thu âm một ứng dụng trên macOS 14.2+ bằng Core Audio process tap.
//!
//! `sink_input` là process object id (index của [`switch_sound_core::Stream`] trên macOS).
//! Tap không tắt tiếng bản gốc; aggregate device riêng tư + IOProc đọc tap (xem
//! `switch_sound_core::backend::coreaudio_route::TapCapture`), ở đây chỉ trộn mono và hạ về 16 kHz.
//! Cần quyền "Ghi âm thanh hệ thống" (NSAudioCaptureUsageDescription); chưa cấp thì chỉ nhận im lặng.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use switch_sound_core::backend::coreaudio_route::{process_alive, TapCapture};
use switch_sound_core::backend::coreaudio_util::Decimator;

use super::{CaptureEvent, SOURCE_GONE};
use crate::SAMPLE_RATE;

pub(super) fn run(sink_input: u32, _monitor: &str, tx: &Sender<CaptureEvent>, stop: &AtomicBool) -> Result<(), String> {
    let cap = TapCapture::start(sink_input).map_err(|e| e.to_string())?;
    let mut dec = Decimator::new(cap.sample_rate(), SAMPLE_RATE as f64);
    let mut raw: Vec<f32> = Vec::with_capacity(48_000);
    let mut buf: Vec<f32> = Vec::with_capacity(SAMPLE_RATE as usize / 5);
    let mut last_check = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(50));
        cap.take(&mut raw);
        dec.push(&raw, &mut buf);
        raw.clear();
        // Gửi theo từng khối ~100 ms như bản PulseAudio.
        if buf.len() >= (SAMPLE_RATE / 10) as usize && tx.send(CaptureEvent::Audio(std::mem::take(&mut buf))).is_err() {
            break; // phía nhận đã đóng
        }
        // Ứng dụng thoát: báo nguồn không còn để phía trên tìm lại.
        if last_check.elapsed() >= Duration::from_secs(1) {
            last_check = Instant::now();
            if !process_alive(sink_input) {
                return Err(SOURCE_GONE.into());
            }
        }
    }
    Ok(())
}
