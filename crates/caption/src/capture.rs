//! Thu âm riêng một luồng phát (sink-input) — không thu micro, không lẫn app khác.
//!
//! Linux: dùng `pa_stream_set_monitor_stream`: một luồng ghi âm gắn vào đúng sink-input,
//! nhận âm thanh dạng f32 mono 16 kHz (máy chủ âm thanh tự chuyển đổi).
//! Windows: process loopback (Windows 10 2004+), thu theo tiến trình của luồng, xem `wasapi.rs`.
//! macOS 14.2+: Core Audio process tap của tiến trình đang phát, tự trộn mono và hạ về 16 kHz.
//! Hệ điều hành khác: chưa hỗ trợ, thu âm kết thúc ngay với [`CaptureEvent::Ended`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::JoinHandle;

#[cfg(target_os = "linux")]
mod pulse;
#[cfg(target_os = "linux")]
use pulse as imp;
#[cfg(target_os = "macos")]
mod coreaudio;
#[cfg(target_os = "macos")]
use coreaudio as imp;
#[cfg(windows)]
mod wasapi;
#[cfg(windows)]
use wasapi as imp;
#[cfg(any(windows, test))]
mod convert;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod stub;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
use stub as imp;

/// Lý do kết thúc khi luồng nguồn không còn (để phía trên phân biệt với lỗi thật).
pub const SOURCE_GONE: &str = "nguồn đã ngừng phát hoặc được chuyển sang thiết bị khác";

pub enum CaptureEvent {
    /// Một đoạn âm thanh (f32, mono, 16 kHz).
    Audio(Vec<f32>),
    /// Thu âm kết thúc: luồng đóng, bị chuyển thiết bị, hoặc lỗi.
    Ended(String),
}

/// Đang thu âm; drop hoặc gọi [`Capture::stop`] để dừng.
pub struct Capture {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Capture {
    /// `sink_input`: index luồng cần thu; `monitor_source`: nguồn monitor của thiết bị luồng đang phát ra.
    pub fn start(sink_input: u32, monitor_source: String, tx: Sender<CaptureEvent>) -> Capture {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let handle = std::thread::Builder::new()
            .name(format!("capture-{sink_input}"))
            .spawn(move || {
                let reason = match imp::run(sink_input, &monitor_source, &tx, &s) {
                    Ok(()) => switch_sound_core::t!("đã dừng"),
                    Err(e) => e,
                };
                let _ = tx.send(CaptureEvent::Ended(reason));
            })
            .expect("tạo luồng thu âm");
        Capture { stop, handle: Some(handle) }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}
