//! Cầu nối tới AI API: app đặt nhà cung cấp dùng cho dịch / nhận dạng, phiên phụ đề đọc ở đây.

use std::sync::RwLock;

use switch_sound_ai::Endpoint;

/// Mã "model nhận dạng" ảo khi nhận dạng qua AI API.
pub const API_MODEL_ID: &str = "ai-api";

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
    /// Nhận dạng giọng nói qua `/audio/transcriptions` (None = không có model "AI API").
    pub stt: Option<Route>,
}

fn cell() -> &'static RwLock<Routes> {
    static R: RwLock<Routes> = RwLock::new(Routes { translate: None, stt: None });
    &R
}

pub fn set(routes: Routes) {
    *cell().write().unwrap() = routes;
}

pub fn get() -> Routes {
    cell().read().unwrap().clone()
}
