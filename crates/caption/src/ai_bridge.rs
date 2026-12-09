//! Cầu nối tới AI API: app đặt nhà cung cấp dùng cho dịch / nhận dạng, phiên phụ đề đọc ở đây.

use std::sync::RwLock;

use switch_sound_ai::Endpoint;

/// Mã "model nhận dạng" ảo khi nhận dạng qua AI API.
pub const API_MODEL_ID: &str = "ai-api";
/// Mã "model nhận dạng" ảo khi nhận dạng realtime qua AI API (WebSocket).
pub const REALTIME_MODEL_ID: &str = "ai-realtime";

/// Một nhà cung cấp đã cấu hình, kèm tên hiển thị.
#[derive(Clone, Debug)]
pub struct Route {
    pub name: String,
    pub endpoint: Endpoint,
}

#[derive(Clone, Debug, Default)]
pub struct Routes {
    /// Dịch phụ đề bằng LLM (None = dịch trên máy).
    pub translate: Option<Route>,
    /// Nhận dạng giọng nói qua AI API (None = không có model "AI API").
    pub stt: Option<Route>,
    /// Nhận dạng realtime (WebSocket) thay vì theo câu (`/audio/transcriptions`).
    /// Chỉ bật khi nhà cung cấp hỗ trợ; app đã kiểm tra trước khi đặt.
    pub stt_realtime: bool,
    /// Ngôn ngữ nói khi nhận dạng qua AI API (None = tự nhận diện).
    pub stt_lang: Option<String>,
}

fn cell() -> &'static RwLock<Routes> {
    static R: RwLock<Routes> = RwLock::new(Routes { translate: None, stt: None, stt_realtime: false, stt_lang: None });
    &R
}

pub fn set(routes: Routes) {
    *cell().write().unwrap() = routes;
}

pub fn get() -> Routes {
    cell().read().unwrap().clone()
}
