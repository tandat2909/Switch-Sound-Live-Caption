//! Phụ đề trực tiếp chạy hoàn toàn trên máy.
//!
//! - [`capture`]: thu âm riêng một luồng (sink-input) qua monitor stream của PulseAudio/PipeWire.
//! - [`asr`]: nhận dạng giọng nói streaming bằng sherpa-onnx.
//! - [`api_stt`], [`realtime_stt`]: nhận dạng qua AI API (theo câu / realtime qua WebSocket).
//! - [`translate`]: client tới tiến trình dịch `switch-sound-translate` (CTranslate2).
//! - [`download`]: tải model lần đầu dùng.
//! - [`session`]: một phiên phụ đề cho một luồng (thu âm -> nhận dạng -> dịch).
//! - [`transcript`]: lưu các câu kèm thời gian, xuất .txt / .srt.

pub mod ai_bridge;
pub mod api_stt;
pub mod asr;
pub mod capture;
pub mod download;
pub mod gpu;
pub mod history;
pub mod models;
pub mod offline;
pub mod realtime_stt;
pub mod session;
pub mod transcript;
pub mod translate;
pub mod whisper;

/// Tần số lấy mẫu đưa vào model nhận dạng.
pub const SAMPLE_RATE: u32 = 16_000;

/// Windows: tiến trình phụ (Whisper, dịch) không mở cửa sổ console riêng
/// (app giao diện chạy ở subsystem "windows" nên không có console để dùng chung).
pub fn no_console(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}
