//! Hệ điều hành chưa có thu âm từng luồng: báo kết thúc ngay.

use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;

use super::CaptureEvent;

pub(super) fn run(
    _sink_input: u32,
    _monitor: &str,
    _tx: &Sender<CaptureEvent>,
    _stop: &AtomicBool,
) -> Result<(), String> {
    Err(switch_sound_core::t!("chưa hỗ trợ thu âm từng luồng trên {}", std::env::consts::OS))
}
